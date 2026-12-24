//! The strict reader of the integer constants slang prints.
//!
//! slang writes a constant with `SVInt::toString` and exact unknowns: a value with an x or z bit
//! is printed in binary, one digit per bit; a known value of at most 32 bits that is not signed
//! 32-bit is printed as `<size>'[s]d<digits>`, a wider known unsigned value in hex, and a signed
//! 32-bit known value as a bare decimal. A negative value has a `-` in front of its magnitude.
//! The reader of the AST (`json.rs`) only checks the shape; this parser checks the value against
//! the type of the node that holds it and refuses everything slang does not print.
//!
//! Cost: `O(len + width)` for binary, octal and hexadecimal; decimal is `O(digits * width / 32)`
//! and is limited to [`MAX_DECIMAL_WIDTH`] bits. No allocation follows a printed size before it
//! has been checked against [`MAX_WIDTH`] and the width of the type.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use sc_api::diag::Diagnostic;
use sc_equiv_model::aig::{AigBuilder, Lit, Trace, eval};
use sc_equiv_model::blast::{self, Encoding, XLit};
use sc_equiv_model::ir::{Bit4, Bits4, Module, Node as ModelNode, Op, Sig, SigId};
use sc_equiv_model::rules::{Rules, ValueRail};

use crate::codes::EQV0107;

/// The widest value or signal the mapping builds, in bits.
pub const MAX_WIDTH: u32 = 1 << 20;

/// The widest value that is read from decimal digits.
pub const MAX_DECIMAL_WIDTH: u32 = 1 << 14;

/// The width and sign of the type of the node that holds a constant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    /// The number of bits of the type.
    pub width: u32,
    /// Whether the type is signed.
    pub signed: bool,
}

fn refuse(text: &str, why: &str) -> Diagnostic {
    let shown: String = text.chars().take(48).collect();
    Diagnostic::new(
        EQV0107,
        format!("constant `{shown}` is not in the form slang prints for its type: {why}"),
    )
}

/// The value of the printed constant `text` as bits, bit 0 first, for a node of type `target`.
///
/// Accepted forms: `'0`, `'1`, `'x`, `'z` (the bit repeated over the type); a bare signed
/// decimal for a signed 32-bit type; `<size>'[s]<base><digits>` with base `b`, `o`, `d` or `h`,
/// where the size is the width of the type and `s` is present exactly when the type is signed,
/// and a `-` is allowed only before a signed literal. A binary digit is `0`, `1`, `x`, `z`
/// (upper case too); octal, decimal and hexadecimal digits are known digits only, because slang
/// prints a value with an unknown bit in binary. `?` and `_` are refused. The digits may be fewer
/// than the width (slang drops leading zeros) and never more.
///
/// # Errors
///
/// `EQV0107` for any other text, a size that is not the width of the type, a value that does not
/// fit the width, or a width above [`MAX_WIDTH`].
pub fn parse_int(text: &str, target: Target) -> Result<Bits4, Diagnostic> {
    if target.width == 0 || target.width > MAX_WIDTH {
        return Err(refuse(
            text,
            "the type is empty or wider than the mapping cap",
        ));
    }
    if let Some(fill) = text.strip_prefix('\'') {
        let bit = match fill {
            "0" => Bit4::Zero,
            "1" => Bit4::One,
            "x" | "X" => Bit4::X,
            "z" | "Z" => Bit4::Z,
            _ => return Err(refuse(text, "an unbased literal has one digit")),
        };
        return Ok(Bits4::repeat(bit, target.width));
    }
    let (negative, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let Some(tick) = body.find('\'') else {
        return bare_decimal(text, negative, body, target);
    };
    let (size_text, rest) = body.split_at(tick);
    let rest = rest.get(1..).unwrap_or_default();
    if size_text.is_empty() || !size_text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(refuse(text, "the size is not a decimal number"));
    }
    if size_text.len() > 10 {
        return Err(refuse(text, "the size has too many digits"));
    }
    let size: u64 = size_text
        .parse()
        .map_err(|_| refuse(text, "the size is not a number"))?;
    if size != u64::from(target.width) {
        return Err(refuse(
            text,
            "the size is not the width of the type of the node",
        ));
    }
    let (signed, rest) = match rest.strip_prefix(['s', 'S']) {
        Some(r) => (true, r),
        None => (false, rest),
    };
    if signed != target.signed {
        return Err(refuse(text, "the sign differs from the type of the node"));
    }
    if negative && !signed {
        return Err(refuse(text, "a minus before an unsigned literal"));
    }
    let mut chars = rest.chars();
    let Some(base) = chars.next() else {
        return Err(refuse(text, "no base"));
    };
    let digits = chars.as_str();
    if digits.is_empty() {
        return Err(refuse(text, "no digits"));
    }
    if negative && !base.eq_ignore_ascii_case(&'d') {
        return Err(refuse(
            text,
            "a minus is printed before a decimal magnitude only",
        ));
    }
    let bits = match base {
        'b' | 'B' => from_radix(text, digits, 1, target.width)?,
        'o' | 'O' => from_radix(text, digits, 3, target.width)?,
        'h' | 'H' => from_radix(text, digits, 4, target.width)?,
        'd' | 'D' => from_decimal(text, digits, negative, target)?,
        _ => return Err(refuse(text, "the base is not b, o, d or h")),
    };
    Ok(bits)
}

fn bare_decimal(
    text: &str,
    negative: bool,
    body: &str,
    target: Target,
) -> Result<Bits4, Diagnostic> {
    if !(target.signed && target.width == 32) {
        return Err(refuse(
            text,
            "a bare decimal is printed for a signed 32-bit type only",
        ));
    }
    from_decimal(text, body, negative, target)
}

/// Binary, octal or hexadecimal digits (`bits_per` bits each), most significant first.
fn from_radix(text: &str, digits: &str, bits_per: u32, width: u32) -> Result<Bits4, Diagnostic> {
    let count = u32::try_from(digits.len()).map_err(|_| refuse(text, "too many digits"))?;
    if count > width.div_ceil(bits_per) {
        return Err(refuse(text, "more digits than the size holds"));
    }
    let mut out = vec![Bit4::Zero; width as usize];
    for (k, c) in digits.chars().rev().enumerate() {
        let k = u32::try_from(k).map_err(|_| refuse(text, "too many digits"))?;
        let low = k * bits_per;
        if bits_per == 1 {
            let bit = match c {
                '0' => Bit4::Zero,
                '1' => Bit4::One,
                'x' | 'X' => Bit4::X,
                'z' | 'Z' => Bit4::Z,
                _ => return Err(refuse(text, "a binary digit is 0, 1, x or z")),
            };
            if let Some(slot) = out.get_mut(low as usize) {
                *slot = bit;
            }
            continue;
        }
        let value = c
            .to_digit(1 << bits_per)
            .ok_or_else(|| refuse(text, "a digit that is not a known digit of the base"))?;
        for j in 0..bits_per {
            if value >> j & 1 == 1 {
                match out.get_mut((low + j) as usize) {
                    Some(slot) => *slot = Bit4::One,
                    None => return Err(refuse(text, "the value does not fit the size")),
                }
            }
        }
    }
    Ok(Bits4::new(out))
}

/// Decimal digits of a known value, with the sign rules of slang's printer: the magnitude of a
/// negative signed value may be 2^(width-1), a non-negative signed one is below 2^(width-1) and
/// an unsigned one below 2^width.
fn from_decimal(
    text: &str,
    digits: &str,
    negative: bool,
    target: Target,
) -> Result<Bits4, Diagnostic> {
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(refuse(
            text,
            "a decimal value has digits only; slang prints an unknown value in binary",
        ));
    }
    if negative && !target.signed {
        return Err(refuse(text, "a minus before an unsigned literal"));
    }
    if target.width > MAX_DECIMAL_WIDTH {
        return Err(refuse(
            text,
            "decimal digits for a value wider than the decimal cap",
        ));
    }
    // The magnitude below 2^width has at most ceil(width * log10(2)) digits; one more is room
    // for the leading zero slang never prints.
    let max_digits = u64::from(target.width) * 30103 / 100_000 + 2;
    if digits.len() as u64 > max_digits {
        return Err(refuse(text, "more digits than the size holds"));
    }
    let words = (target.width as usize).div_ceil(32) + 1;
    let mut acc = vec![0u32; words];
    for b in digits.bytes() {
        let mut carry = u64::from(b - b'0');
        for w in &mut acc {
            let v = u64::from(*w) * 10 + carry;
            *w = (v & 0xffff_ffff) as u32;
            carry = v >> 32;
        }
        if carry != 0 {
            return Err(refuse(text, "the value does not fit the size"));
        }
    }
    let bit_at = |acc: &[u32], i: u32| -> bool {
        acc.get((i / 32) as usize)
            .is_some_and(|w| w >> (i % 32) & 1 == 1)
    };
    // The magnitude must fit: any bit at or above `limit` is an error.
    let limit = if target.signed && !negative {
        target.width - 1
    } else {
        target.width
    };
    let top = u32::try_from(acc.len() * 32).unwrap_or(u32::MAX);
    if (limit..top).any(|i| bit_at(&acc, i)) {
        return Err(refuse(text, "the value does not fit the size"));
    }
    if negative && target.signed {
        // 2^(width-1) is the largest magnitude: bit width-1 may be set only alone.
        let msb = target.width - 1;
        if bit_at(&acc, msb) && (0..msb).any(|i| bit_at(&acc, i)) {
            return Err(refuse(text, "the value does not fit the size"));
        }
    }
    let mut bits: Vec<bool> = (0..target.width).map(|i| bit_at(&acc, i)).collect();
    if negative {
        // Two's complement within the width.
        let mut carry = true;
        for b in &mut bits {
            let inverted = !*b;
            *b = inverted ^ carry;
            carry = inverted && carry;
        }
    }
    Ok(Bits4::new(
        bits.into_iter()
            .map(|b| if b { Bit4::One } else { Bit4::Zero })
            .collect(),
    ))
}

/// The truth of a condition value (IEEE 1800-2023 11.4.11, p. 285): `Some(true)`
/// if some bit is 1, `Some(false)` if every bit is 0, `None` if there is no 1 bit and some bit
/// is x or z.
#[must_use]
pub fn truth(bits: &Bits4) -> Option<bool> {
    if bits.bits().contains(&Bit4::One) {
        Some(true)
    } else if bits.is_two_valued() {
        Some(false)
    } else {
        None
    }
}

/// The most nodes the cone of a signal may have for [`fold`] to follow it.
pub const FOLD_BUDGET: usize = 1 << 14;

/// The value of the signal `s` of `module` if it is a constant: the nodes below it are
/// constants and operators, and the cone has no more than [`FOLD_BUDGET`] nodes. The cone is
/// copied into a module of its own and bit-blasted with the rules the checker uses, then
/// evaluated, so the value is the one the model defines for the operators and no second copy of
/// their meaning exists. `producer[sig]` is the index of the node that drives `sig` in
/// `module.nodes` (`u32::MAX` for none).
///
/// `None` when a leaf is not a constant (a signal with no node, or an op that makes a z, an
/// undriven net or a free value), when the cone is over budget, or when the blaster refuses it.
///
/// Cost: `O(cone)` to copy and `O(AIG size of the cone)` to blast and evaluate; a multiplier
/// or divider of `w` bits costs `O(w^2)` AIG nodes.
#[must_use]
pub fn fold(module: &Module, producer: &[u32], rules: &Rules, s: SigId) -> Option<Bits4> {
    let (small, target, _) = cone_of(module, producer, s, None)?;
    let mut aig = AigBuilder::new();
    let blasted = blast::comb(
        &small,
        Encoding::Dual,
        rules,
        &mut aig,
        &BTreeMap::new(),
        false,
    )
    .ok()?;
    let lits = blasted.sigs.get(&target)?;
    // Keep the literals alive as outputs so that `finish` keeps the cone.
    for (k, l) in lits.iter().enumerate() {
        aig.output(format!("v{k}"), l.v);
        aig.output(format!("x{k}"), l.x);
    }
    let g = aig.finish().ok()?;
    let e = eval(
        &g,
        &Trace {
            init: Vec::new(),
            steps: vec![Vec::new()],
        },
    );
    let bits = lits
        .iter()
        .map(|l| {
            if e.value(0, l.x) {
                Bit4::X
            } else if e.value(0, l.v) {
                Bit4::One
            } else {
                Bit4::Zero
            }
        })
        .collect();
    Some(Bits4::new(bits))
}

/// Whether the condition `s` is true for no value of the signals it reads, so that a loop on it
/// ends (IEEE 1800-2023 12.7.1: a condition that is x or z counts as false). The cone of `s` is
/// followed down to the nodes before `first`, which stand for any value, x included; constants
/// are read wherever they are. It is bit-blasted with the rules of the checker, its value rail
/// being the two-valued operators, and evaluated on three values: 0, 1 and "any". A bit whose
/// value rail is 0 is 0 or x, and it is 0 for each 0 or 1 that an x
/// bit of a signal stands for. An x bit of a constant counts as x: the condition is not true.
///
/// `false` says nothing: the condition may be true, or the cone is over budget, holds a z or is
/// refused by the blaster. Cost: `O(AIG size of the cone)`.
#[must_use]
pub(crate) fn never_true(
    module: &Module,
    producer: &[u32],
    rules: Rules,
    s: SigId,
    first: usize,
) -> bool {
    let Some((small, target, leaves)) = cone_of(module, producer, s, Some(first)) else {
        return false;
    };
    let mut aig = AigBuilder::new();
    let mut inputs = BTreeMap::new();
    for leaf in leaves {
        let bits = (0..small.sigs[leaf.index()].width)
            .map(|b| XLit {
                v: aig.input(format!("v{}_{b}", leaf.0)),
                x: aig.input(format!("x{}_{b}", leaf.0)),
            })
            .collect();
        inputs.insert(leaf, bits);
    }
    let rules = rules.with_value_rail(ValueRail::TwoValued);
    let Ok(blasted) = blast::comb(&small, Encoding::Dual, &rules, &mut aig, &inputs, false) else {
        return false;
    };
    let Some(lits) = blasted.sigs.get(&target) else {
        return false;
    };
    for (k, l) in lits.iter().enumerate() {
        aig.output(format!("v{k}"), l.v);
    }
    let Ok(g) = aig.finish() else {
        return false;
    };
    // `None` is "any value"; variable 0 is the constant false.
    let mut value: Vec<Option<bool>> = vec![None; g.num_vars() as usize + 1];
    if let Some(zero) = value.first_mut() {
        *zero = Some(false);
    }
    let read = |value: &[Option<bool>], l: Lit| -> Option<bool> {
        let v = value.get(l.var() as usize).copied().flatten()?;
        Some(v != l.is_negated())
    };
    for (var, a, b) in g.ands() {
        let v = match (read(&value, a), read(&value, b)) {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (Some(true), Some(true)) => Some(true),
            _ => None,
        };
        if let Some(slot) = value.get_mut(var as usize) {
            *slot = v;
        }
    }
    g.outputs()
        .iter()
        .all(|(_, l)| read(&value, *l) == Some(false))
}

/// The cone of `s` as a module of its own, `s` in it, and the signals it reads that no node of
/// it drives. With `first` the cone ends at the nodes before `first` that are no constants; without
/// it, and for a node that is a leaf by its kind (no driver, a z, a free value), such a signal gives
/// `None`. `None` too for a cone of more than [`FOLD_BUDGET`] nodes.
fn cone_of(
    module: &Module,
    producer: &[u32],
    s: SigId,
    first: Option<usize>,
) -> Option<(Module, SigId, Vec<SigId>)> {
    let node_of = |sig: SigId| -> Option<usize> {
        match producer.get(sig.index()) {
            Some(&p) if p != u32::MAX => Some(p as usize),
            _ => None,
        }
    };
    let mut cone: BTreeSet<usize> = BTreeSet::new();
    let mut open: BTreeSet<SigId> = BTreeSet::new();
    let mut stack = vec![s];
    while let Some(sig) = stack.pop() {
        let at = node_of(sig);
        let node = at.and_then(|i| module.nodes.get(i));
        let is_const = node.is_some_and(|n| matches!(n.op, Op::Const(_)));
        if let Some(first) = first
            && !is_const
            && at.is_none_or(|i| i < first)
        {
            open.insert(sig);
            continue;
        }
        let (i, n) = (at?, node?);
        if !cone.insert(i) {
            continue;
        }
        if cone.len() > FOLD_BUDGET {
            return None;
        }
        if matches!(
            n.op,
            Op::Tristate { .. } | Op::Resolve | Op::Undriven | Op::Free
        ) {
            return None;
        }
        stack.extend(n.args.iter().copied());
    }
    // The cone in node order: an operand is always driven by an earlier node.
    let mut remap: HashMap<SigId, SigId> = HashMap::new();
    let mut sigs: Vec<Sig> = Vec::new();
    let id =
        |sig: SigId, remap: &mut HashMap<SigId, SigId>, sigs: &mut Vec<Sig>| -> Option<SigId> {
            if let Some(r) = remap.get(&sig) {
                return Some(*r);
            }
            let width = module.sigs.get(sig.index())?.width;
            let new = SigId(u32::try_from(sigs.len()).ok()?);
            sigs.push(Sig { width, name: None });
            remap.insert(sig, new);
            Some(new)
        };
    let leaves = open
        .into_iter()
        .map(|sig| id(sig, &mut remap, &mut sigs))
        .collect::<Option<Vec<_>>>()?;
    let mut nodes: Vec<ModelNode> = Vec::with_capacity(cone.len());
    for &i in &cone {
        let n = &module.nodes[i];
        let args = n
            .args
            .iter()
            .map(|a| id(*a, &mut remap, &mut sigs))
            .collect::<Option<Vec<_>>>()?;
        let out = id(n.out, &mut remap, &mut sigs)?;
        nodes.push(ModelNode {
            op: n.op.clone(),
            args,
            out,
        });
    }
    let target = *remap.get(&s)?;
    let small = Module {
        name: String::new(),
        ports: Vec::new(),
        sigs,
        nodes,
        regs: Vec::new(),
        latches: Vec::new(),
        clock_gates: Vec::new(),
        insts: Vec::new(),
    };
    Some((small, target, leaves))
}

/// The value of two-valued `bits` as a signed or unsigned integer, `None` if a bit is x or z or
/// the value does not fit `i64`.
#[must_use]
pub fn to_i64(bits: &Bits4, signed: bool) -> Option<i64> {
    if !bits.is_two_valued() {
        return None;
    }
    let w = bits.bits().len().min(63);
    let negative = signed && bits.bits().last() == Some(&Bit4::One);
    let fill = if negative { Bit4::One } else { Bit4::Zero };
    // Bit 63 and above must repeat the sign (be zero if unsigned) for the value to fit.
    if bits.bits().iter().skip(63).any(|b| *b != fill) {
        return None;
    }
    let mut v: i128 = 0;
    for (i, b) in bits.bits().iter().take(w).enumerate() {
        if *b == Bit4::One {
            v |= 1i128 << i;
        }
    }
    if negative {
        v -= 1i128 << w;
    }
    i64::try_from(v).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(width: u32, signed: bool) -> Target {
        Target { width, signed }
    }

    fn text(b: &Bits4) -> String {
        b.to_string()
    }

    #[test]
    fn binary_with_unknown_digits() {
        assert_eq!(text(&parse_int("4'b10x1", t(4, false)).unwrap()), "4'b10x1");
        assert_eq!(text(&parse_int("4'bzzzz", t(4, false)).unwrap()), "4'bzzzz");
        assert_eq!(text(&parse_int("5'b1", t(5, false)).unwrap()), "5'b00001");
    }

    #[test]
    fn unbased_fill() {
        assert_eq!(text(&parse_int("'1", t(3, false)).unwrap()), "3'b111");
        assert_eq!(text(&parse_int("'x", t(2, false)).unwrap()), "2'bxx");
        assert_eq!(text(&parse_int("'z", t(2, false)).unwrap()), "2'bzz");
    }

    #[test]
    fn bare_decimals_are_signed_32() {
        let v = parse_int("-3", t(32, true)).unwrap();
        assert_eq!(to_i64(&v, true), Some(-3));
        assert_eq!(to_i64(&parse_int("5", t(32, true)).unwrap(), true), Some(5));
        assert!(parse_int("5", t(32, false)).is_err());
        assert!(parse_int("5", t(8, true)).is_err());
    }

    #[test]
    fn sized_decimal_hex_octal() {
        assert_eq!(
            text(&parse_int("16'd5", t(16, false)).unwrap()),
            "16'b0000000000000101"
        );
        assert_eq!(
            text(&parse_int("8'hf0", t(8, false)).unwrap()),
            "8'b11110000"
        );
        assert_eq!(text(&parse_int("6'o17", t(6, false)).unwrap()), "6'b001111");
        let v = parse_int("-4'sd8", t(4, true)).unwrap();
        assert_eq!(text(&v), "4'b1000");
        assert_eq!(to_i64(&v, true), Some(-8));
    }

    #[test]
    fn refusals() {
        let bad = [
            ("4'b1?01", t(4, false)),
            ("4'b1_01", t(4, false)),
            ("4'b10101", t(4, false)),
            ("4'hx", t(4, false)),
            ("4'd1x", t(4, false)),
            ("8'b1", t(4, false)),
            ("4'sb1", t(4, false)),
            ("4'b1", t(4, true)),
            ("-4'd3", t(4, false)),
            ("-'hff", t(8, false)),
            ("-4'sb11", t(4, true)),
            ("4'd16", t(4, false)),
            ("4'sd8", t(4, true)),
            ("-4'sd9", t(4, true)),
            ("'2", t(4, false)),
            ("4'", t(4, false)),
            ("4'q1", t(4, false)),
            ("'b1", t(4, false)),
            ("0'b0", t(1, false)),
            ("99999999999999999999'b1", t(4, false)),
            ("", t(4, false)),
            ("1.5", t(32, true)),
            ("1e3", t(32, true)),
            ("4'h1g", t(8, false)),
            ("2'h4", t(2, false)),
        ];
        for (s, ty) in bad {
            let e = parse_int(s, ty).unwrap_err();
            assert_eq!(e.code().as_str(), "EQV0107", "{s}");
        }
    }

    #[test]
    fn size_is_capped_before_allocation() {
        let e = parse_int("2000000'b1", t(2_000_000, false)).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0107");
        let e = parse_int("1000000000'd1", t(1_000_000_000, false)).unwrap_err();
        assert_eq!(e.code().as_str(), "EQV0107");
    }

    #[test]
    fn truth_and_integers() {
        assert_eq!(
            truth(&parse_int("4'b0100", t(4, false)).unwrap()),
            Some(true)
        );
        assert_eq!(truth(&parse_int("4'b0x00", t(4, false)).unwrap()), None);
        assert_eq!(
            truth(&parse_int("4'b1x00", t(4, false)).unwrap()),
            Some(true)
        );
        assert_eq!(
            truth(&parse_int("4'b0000", t(4, false)).unwrap()),
            Some(false)
        );
        assert_eq!(
            to_i64(&parse_int("4'b1x00", t(4, false)).unwrap(), false),
            None
        );
    }
}
