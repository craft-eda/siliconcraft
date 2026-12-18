//! Names and storage of the Word modules.
//!
//! [`name_modules`] gives each module of the exchange its Word module name: the definition
//! name for the first module of a definition, and its copy `<def>_<k>` (`sc_core::copy_name`) for the others. [`Layouts`] gives
//! the storage of a type, and the leaves of a variable: an unpacked array or struct is stored
//! as one packed leaf per element or field, which is also how a port of such a type is split.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_word::MAX_WIDTH;

use super::location;
use crate::codes::RTL0222;
use crate::exchange::model::{Exchange, Span, Type};

/// The Word module names of an exchange and the parameter-set links they make.
pub(crate) struct Named {
    /// The Word module name of every module, in exchange order.
    pub names: Vec<String>,
    /// `(module, definition)` for each module that is not the first of its definition, sorted
    /// by module: the one place that says what a parameter set is a set of; no reader takes it
    /// from the spelling.
    pub links: Vec<(String, String)>,
}

/// The Word module name of every module of the exchange, in exchange order, and the links.
///
/// The first module of a definition is named like the definition. Later modules of it (other
/// parameter values) are the copies `<def>_<k>` (`sc_core::copy_name`) with the smallest
/// `k >= 1` such that the name is neither the name of a definition of the exchange, nor the
/// name of a library cell (`is_cell`: every cell of the library set, since `_<k>` is a common
/// drive suffix), nor the name of a library cell that an instance names, nor already given.
/// The names depend on the exchange and the library only, so they are stable.
pub(crate) fn name_modules(ex: &Exchange, is_cell: &dyn Fn(&str) -> bool) -> Named {
    let mut taken: BTreeSet<&str> = ex.modules.iter().map(|m| m.def.as_str()).collect();
    for m in &ex.modules {
        for i in &m.insts {
            if let Some(cell) = &i.library_cell {
                taken.insert(cell);
            }
        }
    }
    let mut given: BTreeSet<String> = BTreeSet::new();
    // The names `<def>_1` up to the cursor are taken: a name stays taken once it is, so the
    // search for the next one starts at the cursor and the total cost is linear in the names.
    let mut cursor: BTreeMap<&str, u32> = BTreeMap::new();
    let mut names = Vec::with_capacity(ex.modules.len());
    let mut links = Vec::new();
    for m in &ex.modules {
        let def = m.def.as_str();
        let name = match cursor.get_mut(def) {
            None => {
                cursor.insert(def, 1);
                def.to_owned()
            }
            Some(next) => {
                let n = sc_core::copy_name::fresh_copy_name(def, next, |n| {
                    taken.contains(n) || given.contains(n) || is_cell(n)
                });
                links.push((n.clone(), def.to_owned()));
                n
            }
        };
        given.insert(name.clone());
        names.push(name);
    }
    links.sort();
    Named { names, links }
}

/// [`name_modules`] with no library, the names only.
#[cfg(test)]
pub(crate) fn module_names(ex: &Exchange) -> Vec<String> {
    name_modules(ex, &|_| false).names
}

/// One packed part of the storage of a variable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Leaf {
    /// The text after the variable name: empty for a packed variable, `[1][0]` for an array
    /// element, `.f` for a struct field, and both for an array of structs, such as `[1].f`.
    pub suffix: String,
    /// The width in bits.
    pub width: u32,
    /// Whether the leaf is a four-state type.
    pub four: bool,
    /// Whether the type has a declared packed range (`logic [0:0]`), as against a scalar.
    pub ranged: bool,
}

/// The storage in bits of every type of the exchange.
pub(crate) struct Layouts {
    /// Per type: the bits of storage, saturated at `u64::MAX`.
    bits: Vec<u64>,
    /// Per type: whether a leaf is a four-state type.
    four: Vec<bool>,
    /// Per type: whether an unpacked array is in the type.
    array: Vec<bool>,
}

impl Layouts {
    /// Computes the storage of every type in one pass: element and field types are earlier in
    /// the table (`RTL0105`).
    pub(crate) fn new(ex: &Exchange) -> Layouts {
        let mut bits: Vec<u64> = Vec::with_capacity(ex.types.len());
        let mut four: Vec<bool> = Vec::with_capacity(ex.types.len());
        let mut array: Vec<bool> = Vec::with_capacity(ex.types.len());
        for t in &ex.types {
            let flag = |i: u32, v: &[bool]| {
                usize::try_from(i)
                    .ok()
                    .and_then(|i| v.get(i))
                    .copied()
                    .unwrap_or(false)
            };
            let (f, a) = match t {
                Type::Bits { four_state, .. } => (*four_state, false),
                Type::Array { elem, .. } => (flag(*elem, &four), true),
                Type::Struct { fields } => (
                    fields.iter().any(|f| flag(f.ty, &four)),
                    fields.iter().any(|f| flag(f.ty, &array)),
                ),
            };
            four.push(f);
            array.push(a);
            let of = |i: u32, bits: &[u64]| {
                usize::try_from(i)
                    .ok()
                    .and_then(|i| bits.get(i))
                    .copied()
                    .unwrap_or(u64::MAX)
            };
            let n = match t {
                Type::Bits { width, .. } => u64::from(*width),
                Type::Array { elem, left, right } => {
                    let count = (i64::from(*left) - i64::from(*right)).unsigned_abs() + 1;
                    count.saturating_mul(of(*elem, &bits))
                }
                Type::Struct { fields } => fields
                    .iter()
                    .fold(0u64, |s, f| s.saturating_add(of(f.ty, &bits))),
            };
            bits.push(n);
        }
        Layouts { bits, four, array }
    }

    /// The bits of storage of type `ty`, saturated at `u64::MAX`; `None` for a type that is
    /// not in the exchange.
    pub(crate) fn storage(&self, ty: u32) -> Option<u64> {
        self.bits.get(usize::try_from(ty).ok()?).copied()
    }

    /// Whether a leaf of type `ty` is a four-state type.
    pub(crate) fn is_four(&self, ty: u32) -> bool {
        usize::try_from(ty)
            .ok()
            .and_then(|i| self.four.get(i))
            .copied()
            .unwrap_or(false)
    }

    /// Whether an unpacked array is in type `ty`, itself or in a field.
    pub(crate) fn has_array(&self, ty: u32) -> bool {
        usize::try_from(ty)
            .ok()
            .and_then(|i| self.array.get(i))
            .copied()
            .unwrap_or(false)
    }

    /// The bit offset of field `index` of the struct type `ty`: the storage of the fields
    /// before it. The first field holds the lowest bits.
    pub(crate) fn field_offset(&self, ex: &Exchange, ty: u32, index: u32) -> Option<u64> {
        let Some(Type::Struct { fields }) = ex.types.get(usize::try_from(ty).ok()?) else {
            return None;
        };
        let upto = usize::try_from(index).ok()?;
        fields.get(upto)?;
        fields[..upto]
            .iter()
            .try_fold(0u64, |s, f| Some(s.saturating_add(self.storage(f.ty)?)))
    }

    /// The bits of storage of type `ty`.
    ///
    /// # Errors
    /// `RTL0222` when the storage is more than the Word IR holds in one value.
    pub(crate) fn width_of(
        &self,
        ex: &Exchange,
        ty: u32,
        what: &str,
        span: &Span,
    ) -> Result<u32, Diagnostic> {
        let total = usize::try_from(ty)
            .ok()
            .and_then(|i| self.bits.get(i))
            .copied()
            .unwrap_or(u64::MAX);
        match u32::try_from(total) {
            Ok(w) if w <= MAX_WIDTH => Ok(w),
            _ => Err(Diagnostic::new(
                RTL0222,
                format!(
                    "`{what}` has {} bits of storage, more than the {MAX_WIDTH} bits of one Word IR value",
                    if total == u64::MAX {
                        "more than 2^64".to_owned()
                    } else {
                        total.to_string()
                    }
                ),
            )
            .at(location(ex, span))),
        }
    }

    /// The leaves of a variable of type `ty`, in declaration order: array elements from the
    /// left bound to the right bound, struct fields in order. A packed type is one leaf. The
    /// first leaf holds the lowest bits of the storage.
    ///
    /// # Errors
    /// `RTL0222` when the storage is more than the Word IR holds in one value.
    pub(crate) fn leaves(
        &self,
        ex: &Exchange,
        ty: u32,
        what: &str,
        span: &Span,
    ) -> Result<Vec<Leaf>, Diagnostic> {
        let total = usize::try_from(ty)
            .ok()
            .and_then(|i| self.bits.get(i))
            .copied()
            .unwrap_or(u64::MAX);
        if total > u64::from(MAX_WIDTH) {
            return Err(Diagnostic::new(
                RTL0222,
                format!(
                    "`{what}` has {} bits of storage, more than the {MAX_WIDTH} bits of one Word IR value",
                    if total == u64::MAX {
                        "more than 2^64".to_owned()
                    } else {
                        total.to_string()
                    }
                ),
            )
            .at(location(ex, span)));
        }
        let mut out = Vec::new();
        // An explicit stack: the work is `(type, suffix)`, popped in declaration order.
        let mut stack = vec![(ty, String::new())];
        while let Some((t, suffix)) = stack.pop() {
            match usize::try_from(t).ok().and_then(|i| ex.types.get(i)) {
                Some(Type::Bits {
                    width,
                    four_state,
                    packed,
                    ..
                }) => out.push(Leaf {
                    suffix,
                    width: *width,
                    four: *four_state,
                    ranged: !packed.is_empty(),
                }),
                Some(Type::Array { elem, left, right }) => {
                    let step: i64 = if left <= right { 1 } else { -1 };
                    let count = (i64::from(*left) - i64::from(*right)).unsigned_abs() + 1;
                    // Pushed in reverse so that the first element is popped first.
                    for k in (0..count).rev() {
                        let index = i64::from(*left)
                            + step * i64::try_from(k).map_err(|_| too_large(ex, what, span))?;
                        stack.push((*elem, format!("{suffix}[{index}]")));
                    }
                }
                Some(Type::Struct { fields }) => {
                    for f in fields.iter().rev() {
                        stack.push((f.ty, format!("{suffix}.{}", f.name)));
                    }
                }
                None => return Err(too_large(ex, what, span)),
            }
        }
        Ok(out)
    }
}

fn too_large(ex: &Exchange, what: &str, span: &Span) -> Diagnostic {
    Diagnostic::new(
        RTL0222,
        format!("the type of `{what}` is not in the exchange or is too large"),
    )
    .at(location(ex, span))
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    reason = "a builder `b`, a module `m` and a type `t`"
)]
mod tests {
    use super::*;
    use crate::exchange::build::{ExBuilder, span};
    use crate::exchange::model::Field;

    /// An exchange with the modules `defs` (a definition name each) and one top module.
    fn named(defs: &[&str]) -> Exchange {
        let mut b = ExBuilder::new();
        for d in defs {
            b.module(d).done();
        }
        // Every module is a top module, so that the exchange is valid.
        let top: Vec<u32> = (0..u32::try_from(defs.len()).unwrap()).collect();
        b.finish(&top)
    }

    #[test]
    fn first_module_of_a_definition_keeps_its_name() {
        let names = module_names(&named(&["adder", "top", "adder", "adder", "top"]));
        assert_eq!(
            names,
            ["adder", "top", "adder_1", "adder_2", "top_1"].map(String::from)
        );
    }

    #[test]
    fn a_name_that_a_definition_has_is_skipped() {
        // `adder_1` is a definition of its own, so the second `adder` is `adder_2`, even
        // though the definition comes later in the exchange.
        let names = module_names(&named(&["adder", "adder", "adder_1", "adder"]));
        assert_eq!(
            names,
            ["adder", "adder_2", "adder_1", "adder_3"].map(String::from)
        );
    }

    /// A library cell that no instance names is skipped too (`_<k>` is a common drive suffix).
    #[test]
    fn a_library_cell_that_no_instance_names_is_skipped() {
        let named = name_modules(&named(&["adder", "adder"]), &|n| n == "adder_1");
        assert_eq!(named.names, ["adder", "adder_2"].map(String::from));
        assert_eq!(named.links, [("adder_2".to_owned(), "adder".to_owned())]);
    }

    #[test]
    fn a_library_cell_name_is_skipped() {
        let mut b = ExBuilder::new();
        let t = b.bits(1, false, false);
        let mut m = b.module("adder");
        m.input("a", t);
        m.done();
        let mut m = b.module("adder");
        m.input("a", t);
        m.done();
        let mut top = b.module("top");
        let a = top.input("a", t);
        let r = top.refv(a);
        top.inst("u0", 0, &[Some(r)]);
        let r = top.refv(a);
        top.inst("u1", 1, &[Some(r)]);
        top.inst_library("g", "adder_1", &[]);
        top.done();
        let ex = b.finish(&[2]);
        assert_eq!(
            module_names(&ex),
            ["adder", "adder_2", "top"].map(String::from)
        );
    }

    #[test]
    fn many_specialisations_are_linear() {
        // A quadratic search would not finish.
        let defs = vec!["m"; 20_000];
        let names = module_names(&named(&defs));
        assert_eq!(names[0], "m");
        assert_eq!(names[19_999], "m_19999");
        let unique: BTreeSet<&String> = names.iter().collect();
        assert_eq!(unique.len(), names.len());
    }

    fn array_ex() -> Exchange {
        let mut b = ExBuilder::new();
        b.bits(8, false, false);
        b.bits(4, false, true);
        b.module("t").done();
        let mut ex = b.finish(&[0]);
        // 2: a [2] of 8 bits; 3: [1:0] of 4 bits; 4: [0:2] of 3 (a 2-d array); 5: struct { 8 bits x; [2] y; };
        // 6: [1:0] of that struct.
        ex.types.push(Type::Array {
            elem: 0,
            left: 0,
            right: 1,
        });
        ex.types.push(Type::Array {
            elem: 1,
            left: 1,
            right: 0,
        });
        ex.types.push(Type::Array {
            elem: 3,
            left: 0,
            right: 2,
        });
        ex.types.push(Type::Struct {
            fields: vec![
                Field {
                    name: "x".into(),
                    ty: 0,
                    init: None,
                },
                Field {
                    name: "y".into(),
                    ty: 2,
                    init: None,
                },
            ],
        });
        ex.types.push(Type::Array {
            elem: 5,
            left: 1,
            right: 0,
        });
        ex
    }

    #[test]
    fn leaves_follow_declaration_order() {
        let ex = array_ex();
        let l = Layouts::new(&ex);
        let names = |ty| -> Vec<(String, u32, bool)> {
            l.leaves(&ex, ty, "v", &span())
                .unwrap()
                .into_iter()
                .map(|x| (x.suffix, x.width, x.four))
                .collect()
        };
        assert_eq!(names(0), [(String::new(), 8, false)]);
        assert_eq!(
            names(2),
            [("[0]".to_owned(), 8, false), ("[1]".to_owned(), 8, false)]
        );
        // A descending dimension counts down from its left bound; two dimensions are `[i][j]`.
        let m: Vec<String> = names(4).into_iter().map(|x| x.0).collect();
        assert_eq!(
            m,
            ["[0][1]", "[0][0]", "[1][1]", "[1][0]", "[2][1]", "[2][0]"]
        );
        assert!(names(4).iter().all(|x| x.1 == 4 && x.2));
        // A struct: its fields in order, and an array of structs: both.
        let s: Vec<String> = names(5).into_iter().map(|x| x.0).collect();
        assert_eq!(s, [".x", ".y[0]", ".y[1]"]);
        let a: Vec<String> = names(6).into_iter().map(|x| x.0).collect();
        assert_eq!(
            a,
            [
                "[1].x", "[1].y[0]", "[1].y[1]", "[0].x", "[0].y[0]", "[0].y[1]"
            ]
        );
    }

    #[test]
    fn too_much_storage_is_rtl0222_before_anything_is_built() {
        let mut ex = array_ex();
        // 2^24 + 8 bits of storage: `[0:2^21]` of 8 bits.
        ex.types.push(Type::Array {
            elem: 0,
            left: 0,
            right: 1 << 21,
        });
        // An array of arrays whose storage overflows u64.
        let big = u32::try_from(ex.types.len()).unwrap();
        ex.types.push(Type::Array {
            elem: big - 1,
            left: 0,
            right: i32::MAX,
        });
        ex.types.push(Type::Array {
            elem: big,
            left: 0,
            right: i32::MAX,
        });
        ex.types.push(Type::Array {
            elem: big + 1,
            left: 0,
            right: i32::MAX,
        });
        let l = Layouts::new(&ex);
        let e = l.leaves(&ex, big - 1, "mem", &span()).unwrap_err();
        assert_eq!(e.code(), RTL0222);
        assert_eq!(
            e.message,
            "`mem` has 16777224 bits of storage, more than the 16777216 bits of one Word IR value"
        );
        let e = l.leaves(&ex, big + 2, "mem", &span()).unwrap_err();
        assert_eq!(e.code(), RTL0222);
        assert!(e.message.contains("more than 2^64"), "{}", e.message);
    }
}
