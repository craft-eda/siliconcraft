//! Notes for the datapath region calls that change region tags.

use craft_api::diag::{Diagnostic, Location, ObjRef};
use std::sync::Arc;

use craft_core::id::DpRegionId;

use crate::error::{DB0016, DB0017};

/// What an arithmetic datapath region computes.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ArithKind {
    /// `a + b + cin`: the sum bits and the carry-out.
    Add,
    /// Only the carry-out of `a + b + cin` (a comparator): no sum bits.
    CarryOut,
    /// The read of a memory: a one-hot AND-OR tree per data bit over the row selects (roles
    /// `Row` and `RData`). The width is the number of data bits.
    ArrayRead,
    /// A multiplier or a multi-operand add tree: the partial products and the counters that
    /// reduce them to two rows. Its final adder is an `Add` region whose parent is this one.
    /// The addends of the tree and the roles `FuseA` and `FuseB` are on this region, and its
    /// outputs (`Sum(i)`) are the sum bits of the final adder.
    Sum,
}

impl ArithKind {
    /// The stored code.
    #[must_use]
    pub const fn code(self) -> u32 {
        match self {
            ArithKind::Add => 1,
            ArithKind::CarryOut => 2,
            ArithKind::ArrayRead => 3,
            ArithKind::Sum => 4,
        }
    }

    /// The kind of a stored code.
    #[must_use]
    pub const fn from_code(c: u32) -> Option<ArithKind> {
        match c {
            1 => Some(ArithKind::Add),
            2 => Some(ArithKind::CarryOut),
            3 => Some(ArithKind::ArrayRead),
            4 => Some(ArithKind::Sum),
            _ => None,
        }
    }
}

/// The role of a boundary signal of an arithmetic region.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    /// Operand bit `a[i]`.
    A(u32),
    /// Operand bit `b[i]`.
    B(u32),
    /// The carry-in.
    Cin,
    /// Sum bit `i`.
    Sum(u32),
    /// The carry-out.
    Cout,
    /// Bit `i` of the operand, or of the factor `a` of the product, of addend `k` (see
    /// [`Addend`]): `FuseA(k, i)`.
    FuseA(u32, u32),
    /// Bit `i` of the factor `b` of the product of addend `k`: `FuseB(k, i)`.
    FuseB(u32, u32),
    /// The select of row `r` of the read port `p` of a memory: `Row(p, r)`, the hit of the
    /// position against row `r`. At most one select of the port is set: exactly one when the
    /// position is in range, none when it is out of range. The port is 0 until the write side
    /// has regions of its own.
    Row(u32, u32),
    /// Bit `b` of the data that a read of a memory returns.
    RData(u32),
}

impl Role {
    /// True for the outputs of a region: a sum bit, the carry-out and a data bit of an array
    /// read.
    #[must_use]
    pub const fn is_output(self) -> bool {
        matches!(self, Role::Sum(_) | Role::Cout | Role::RData(_))
    }

    /// Whether a pass may take the role out when the row it is on goes because nothing reads
    /// it: the outputs, and the row selects of an array read (`array`: the region has a
    /// data role; a row whose data is constant has no gate that reads its select). Any other
    /// role is an input of the region, and a region that lost one is no longer what it was.
    #[must_use]
    pub const fn is_prunable(self, array: bool) -> bool {
        self.is_output() || (array && matches!(self, Role::Row(..)))
    }

    /// True for the roles of a fused multiply-add record (`FuseA`, `FuseB`).
    #[must_use]
    pub const fn is_fuse(self) -> bool {
        matches!(self, Role::FuseA(..) | Role::FuseB(..))
    }

    /// The stored code as (tag, addend, index); the addend is 0 but for `FuseA` and `FuseB`.
    #[must_use]
    pub const fn code(self) -> (u32, u32, u32) {
        match self {
            Role::A(i) => (0, 0, i),
            Role::B(i) => (1, 0, i),
            Role::Cin => (2, 0, 0),
            Role::Sum(i) => (3, 0, i),
            Role::Cout => (4, 0, 0),
            Role::FuseA(k, i) => (5, k, i),
            Role::FuseB(k, i) => (6, k, i),
            Role::Row(p, r) => (7, p, r),
            Role::RData(b) => (8, 0, b),
        }
    }

    /// The role of a stored code.
    #[must_use]
    pub const fn from_code(tag: u32, k: u32, i: u32) -> Option<Role> {
        match (tag, k, i) {
            (0, 0, i) => Some(Role::A(i)),
            (1, 0, i) => Some(Role::B(i)),
            (2, 0, 0) => Some(Role::Cin),
            (3, 0, i) => Some(Role::Sum(i)),
            (4, 0, 0) => Some(Role::Cout),
            (5, k, i) => Some(Role::FuseA(k, i)),
            (6, k, i) => Some(Role::FuseB(k, i)),
            (7, p, r) => Some(Role::Row(p, r)),
            (8, 0, b) => Some(Role::RData(b)),
            _ => None,
        }
    }
}

/// One boundary signal of an arithmetic region: the role and either its net with whether the net
/// carries the complement of the signal of the role (the cover made the signal in the other
/// polarity), or, with no net, the constant value of the signal (the flag is the value).
pub type PortNet = (Role, Option<craft_core::id::NetId>, bool);

/// The record of an arithmetic region: what it computes, over how many bits, and the operator
/// region it sits in.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ArithRecord {
    /// What the region computes.
    pub kind: ArithKind,
    /// The operand width.
    pub width: u32,
    /// The region that holds this one: the operator region of the design, or, for the final
    /// adder of a multiplier or add tree, its `Sum` region.
    pub parent: Option<DpRegionId>,
    /// The architecture the region is built as: the code of a prefix adder (`sc_synth::prefix`
    /// names the codes; 0 is the Brent-Kung adder of the lowering). The stage `datapath` sets the
    /// choice; only an `Add` region has one that is not 0.
    pub arch: u32,
}

/// How the bits of a plain addend are extended to the width of the tree.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Ext {
    /// The operand has the width of the tree.
    None,
    /// Zero extension of the low `width_a` bits.
    Zero,
    /// Sign extension of the low `width_a` bits.
    Sign,
}

/// One addend of a counter tree: a signed operand or product, extended and shifted, whose bits
/// are boundary signals of the region by the roles `FuseA(k, i)` and `FuseB(k, i)` (`k` the
/// position in the list).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the flags of one stored word: subtracted, product, signs of the factors, constant"
)]
pub struct Addend {
    /// The addend is subtracted.
    pub neg: bool,
    /// A product `a * b` of two operands (roles `FuseA` and `FuseB`) instead of one operand
    /// (role `FuseA`).
    pub product: bool,
    /// How a plain operand is extended; `Ext::None` for a product.
    pub ext: Ext,
    /// The number of bits of `a`: all of its bits, or the low bits that the extension (or, for
    /// a product, the sign) is taken from.
    pub width_a: u32,
    /// The same for `b`; 0 for a plain operand.
    pub width_b: u32,
    /// `a` of a product is the sign extension of its low `width_a` bits.
    pub signed_a: bool,
    /// The same for `b`. The product takes the Baugh-Wooley rows when both are signed.
    pub signed_b: bool,
    /// The addend is shifted left by this many bits, modulo `2^width` of the region.
    pub shift: u32,
    /// A product whose factor `b` is a constant (its bits are constant boundary signals): the
    /// rows are the shifted copies of `a` of the canonical signed digits of the constant
    /// (Reitwiesner), each digit a row added or subtracted. Only a product has it.
    pub constant: bool,
}

impl Addend {
    /// The stored flags: bit 0 subtracted, bit 1 product, bits 2 and 3 the extension (0 none,
    /// 1 zero, 2 sign), bits 4 and 5 the signs of `a` and `b`, bit 6 a product by a constant.
    #[must_use]
    pub const fn flags(self) -> u32 {
        let ext = match self.ext {
            Ext::None => 0,
            Ext::Zero => 1,
            Ext::Sign => 2,
        };
        (self.neg as u32)
            | (self.product as u32) << 1
            | ext << 2
            | (self.signed_a as u32) << 4
            | (self.signed_b as u32) << 5
            | (self.constant as u32) << 6
    }

    /// The addend of stored flags, widths and shift; `None` for a flag that is not allowed (an
    /// extension of a product, a zero width of `a`, a width of `b` that does not fit `product`).
    #[must_use]
    pub const fn from_stored(flags: u32, width_a: u32, width_b: u32, shift: u32) -> Option<Addend> {
        if flags >> 7 != 0 || width_a == 0 {
            return None;
        }
        let product = flags & 2 != 0;
        let ext = match (flags >> 2) & 3 {
            0 => Ext::None,
            1 => Ext::Zero,
            2 => Ext::Sign,
            _ => return None,
        };
        let signed_a = flags & 16 != 0;
        let signed_b = flags & 32 != 0;
        let constant = flags & 64 != 0;
        if product {
            if width_b == 0 || !matches!(ext, Ext::None) || (constant && (signed_a || signed_b)) {
                return None;
            }
        } else if width_b != 0 || signed_a || signed_b || constant {
            return None;
        }
        Some(Addend {
            neg: flags & 1 != 0,
            product,
            ext,
            width_a,
            width_b,
            signed_a,
            signed_b,
            shift,
            constant,
        })
    }
}

/// The addends of a counter tree (the `Sum` region that holds them): the outputs are the `Sum`
/// roles of the region, the sum of the addends modulo `2^width`.
pub type Addends = Arc<[Addend]>;

/// True when `role` is no fused role, or names a bit of a listed addend (a `FuseB` only on a
/// product).
#[must_use]
pub fn fuse_role_fits(role: Role, addends: &[Addend]) -> bool {
    match role {
        Role::FuseA(k, i) => addends.get(k as usize).is_some_and(|a| i < a.width_a),
        Role::FuseB(k, i) => addends
            .get(k as usize)
            .is_some_and(|a| a.product && i < a.width_b),
        _ => true,
    }
}

/// Joins level names as prose: `netlist`, `netlist and b`, `netlist, b and c`. The
/// netlist always changes, so it comes first and `extra` follows it.
fn list(extra: &[&str]) -> String {
    let all: Vec<&str> = std::iter::once("netlist")
        .chain(extra.iter().copied())
        .collect();
    match all.split_last() {
        Some((last, init)) if !init.is_empty() => format!("{} and {last}", init.join(", ")),
        _ => "netlist".to_owned(),
    }
}

fn at(id: DpRegionId) -> Location {
    Location::Object {
        obj: ObjRef::DpRegion(id),
        at: None,
    }
}

/// The note `DB0016` for a dissolved region. The note always names the netlist; `extra`
/// names the other levels that changed (`"word"`, `"bit"`), so one note covers the whole
/// transaction.
#[must_use]
pub fn dissolved_note(extra: &[&str], dp_region: DpRegionId, name: &str) -> Diagnostic {
    Diagnostic::new(
        DB0016,
        format!(
            "datapath region \"{name}\" ({dp_region}) dissolved in the {}",
            list(extra)
        ),
    )
    .at(at(dp_region))
}

/// The note `DB0017` for two merged regions: `from` is now part of `into`. The note always
/// names the netlist; `extra` names the other levels that changed.
#[must_use]
pub fn merged_note(
    extra: &[&str],
    into: DpRegionId,
    into_name: &str,
    from: DpRegionId,
    from_name: &str,
) -> Diagnostic {
    Diagnostic::new(
        DB0017,
        format!(
            "datapath region \"{from_name}\" ({from}) merged into \"{into_name}\" ({into}) in the {}",
            list(extra)
        ),
    )
    .at(at(into))
    .at(at(from))
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_api::diag::Severity;

    #[test]
    fn array_codes_round_trip() {
        assert_eq!(ArithKind::from_code(3), Some(ArithKind::ArrayRead));
        assert_eq!(ArithKind::ArrayRead.code(), 3);
        for r in [Role::Row(1, 255), Role::RData(77)] {
            let (t, k, i) = r.code();
            assert_eq!(Role::from_code(t, k, i), Some(r));
        }
        assert_eq!(Role::Row(1, 2).code(), (7, 1, 2));
        assert_eq!(Role::RData(9).code(), (8, 0, 9));
        // `RData` has no second index.
        assert_eq!(Role::from_code(8, 1, 9), None);
        assert_eq!(ArithKind::from_code(4), Some(ArithKind::Sum));
        assert_eq!(ArithKind::Sum.code(), 4);
        assert_eq!(ArithKind::from_code(5), None);
    }

    #[test]
    fn dissolved_note_names_the_levels() {
        let r = DpRegionId::new(3);
        let n = dissolved_note(&["word", "bit"], r, "mac_0");
        assert_eq!(
            n.message,
            "datapath region \"mac_0\" (dp_region#3) dissolved in the netlist, word and bit"
        );
        assert_eq!((n.code(), n.severity()), (&DB0016, Severity::Note));
        assert_eq!(n.locations, vec![at(r)]);
        let n = dissolved_note(&[], r, "mac_0");
        assert!(n.message.ends_with("dissolved in the netlist"));
        let n = dissolved_note(&["bit"], r, "m");
        assert!(n.message.ends_with("in the netlist and bit"));
    }

    #[test]
    fn merged_note_names_both_regions() {
        let (r, s) = (DpRegionId::new(0), DpRegionId::new(1));
        let n = merged_note(&["word"], r, "mac_0", s, "mac_1");
        assert_eq!(
            n.message,
            "datapath region \"mac_1\" (dp_region#1) merged into \"mac_0\" (dp_region#0) in the netlist and word"
        );
        assert_eq!((n.code(), n.severity()), (&DB0017, Severity::Note));
        assert_eq!(n.locations, vec![at(r), at(s)]);
    }
}

#[cfg(test)]
pub(crate) fn sample_fused() -> Addends {
    Arc::from(vec![
        Addend {
            neg: false,
            product: true,
            ext: Ext::None,
            width_a: 5,
            width_b: 6,
            signed_a: true,
            signed_b: true,
            shift: 0,
            constant: false,
        },
        Addend {
            neg: true,
            product: false,
            ext: Ext::Sign,
            width_a: 4,
            width_b: 0,
            signed_a: false,
            signed_b: false,
            shift: 2,
            constant: false,
        },
    ])
}

#[cfg(test)]
mod addend_tests {
    use super::{Addend, Ext};

    fn product(constant: bool, signed: bool) -> Addend {
        Addend {
            neg: true,
            product: true,
            ext: Ext::None,
            width_a: 8,
            width_b: 8,
            signed_a: signed,
            signed_b: signed,
            shift: 1,
            constant,
        }
    }

    #[test]
    fn the_constant_flag_round_trips_and_only_a_product_unsigned_has_it() {
        let a = product(true, false);
        assert_eq!(Addend::from_stored(a.flags(), 8, 8, 1), Some(a));
        // A product by a constant has no sign flags; a plain operand has no constant flag.
        assert_eq!(
            Addend::from_stored(product(true, true).flags(), 8, 8, 1),
            None
        );
        let plain = Addend {
            product: false,
            width_b: 0,
            ..product(true, false)
        };
        assert_eq!(Addend::from_stored(plain.flags(), 8, 0, 1), None);
        assert_eq!(Addend::from_stored(1 << 7, 8, 0, 0), None);
    }
}
