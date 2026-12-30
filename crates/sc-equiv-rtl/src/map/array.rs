//! Unpacked arrays and instance arrays.
//!
//! The rules follow IEEE 1800-2023 clauses 7.4 (arrays), 7.6 (array assignment), 11.5.1
//! (selects) and 23.3.2 (instance arrays).
//!
//! - An unpacked array of packed elements, of one or more dimensions, is laid out as the packed
//!   array of the same dimensions: one signal of `elements * element width` bits, the first
//!   declared element in the most significant bits. That is the order of an array assignment
//!   (7.6: the leftmost element of the source goes to the leftmost element of the target, whatever
//!   the declared indices), and the order of the names of its bits (`mem[3][5]` is bit 5 of the
//!   element 3). Everything that reads or writes a packed array then reads or writes the array,
//!   with the rules of the expression and statement modules: a constant index selects the
//!   element; an index that is x or outside the array reads x (a two-state element: 0, 11.5.1,
//!   p. 295); a computed index selects through a dynamic slice; a slice or a whole array is a
//!   range of elements; a write follows the write rule of the combinational blocks (the index is
//!   read at its place in the block, an index outside the array writes nothing, an index that may
//!   be x merges, also into a two-state array).
//! - The declared name of an array is one item with a range for each dimension, `mem[0:3][7:0]`
//!   for `logic [7:0] mem [4]`, so the bit names are those of the elements. A port and a register
//!   are named for each element instead ([`elements`]): `mem[3][7:0]`, with the indices as
//!   declared, in the declaration order of the elements.
//! - A port of an unpacked array is one port for each element (the miter pairs them by name and
//!   width, the key of an element port is `mem[3]`). An input element port is a signal of its own
//!   and the signal of the array is their concatenation; an output element port is a slice of the
//!   signal of the array. Only the directions input and output are read; another direction is
//!   `EQV0133`.
//! - A register array is one register for each element that a block writes ([`crate::map::proc_ff`]
//!   splits the registers at the element boundaries and names each by its indices).
//! - A parameter that is an array is a table: its value is read from the printed assignment
//!   pattern `'{a, b, ...}` (nested for several dimensions) by [`table`], the first value being
//!   the first declared element. A table is a constant, so a read with a constant index folds to
//!   a constant, and a computed index selects among constants.
//! - An instance array is one instance for each element, named `u[i]` with the declared index
//!   (`u[2][1]` for two dimensions). The elements are listed in the order of the declared range,
//!   the first instance taking the most significant bits of a connection that is wider than the
//!   port (23.3.3.5); slang has already split the connections.
//! - `foreach` over an unpacked array is unrolled by the loop rules.
//!
//! Costs. `N` is the number of elements and `W` the width of one. A constant read is one slice,
//! `O(W)` bits. A read through a computed index of rows wider than one bit is one select over
//! the rows ([`select_read`]), `index == k ? row k : ...`: four nodes for each row, so `O(N)` nodes
//! and `O(N * W)` bits, which blast to `O(N * W)` gates (a dynamic slice blasts to `O(N * W * W)`).
//! An index with an x bit reads all x and one outside the array reads x (0 for a two-state array). A write through a computed index
//! is one select for each element, `index == k ? new : old`: one constant, one comparison, two
//! slices and one mux, five nodes of at most `W` bits for each element and one concatenation of
//! the `N` results, so `O(N)` nodes and `O(N * W)` bits; there is no select for each bit of the
//! array, and the number of nodes does not depend on `W`. The same holds for a packed array of
//! rows. A write with a constant index is one concatenation of three parts, `O(N * W)` bits. A
//! table is read once, `O(len)` for a text of `len` bytes. Naming the elements of a port or a
//! register array costs `O(N)` names. An instance array costs `O(N)` instances, each as an
//! instance of its module. The recursion depth is the number of dimensions, at most the nesting
//! of a type (64).

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::{Bit4, Bits4, DeclName, NamePiece, Op, SelectForm, Selector, SigId};

use crate::ast::{Node, NodeId};
use crate::codes::{EQV0107, EQV0133};
use crate::map::constant::{Target, parse_int};
use crate::map::expr::{ExprCtx, TypeInfo, index_const, parse_range};

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
pub const SUPPORTED: &[Construct] = sc_api::construct_table! {
    Supported("SymbolKind", "a fixed-size unpacked array type of packed elements: laid out as the packed array of the same dimensions, 7.4"; "FixedSizeUnpackedArrayType");
    Supported("SymbolKind", "an instance array, 23.3.2: one instance for each element"; "InstanceArray");
};

type R<T> = Result<T, Vec<Diagnostic>>;

/// The deepest nesting of array dimensions the mapping follows.
const MAX_DIMS: usize = 64;

/// Maps an element read or a slice whose value has a type the mapping cannot read as an array
/// of packed elements (for example an array of unpacked structures).
///
/// # Errors
///
/// `EQV0133`, always.
pub fn map_select(
    _ctx: &mut ExprCtx<'_>,
    e: &Node,
) -> Result<sc_equiv_model::ir::SigId, Vec<Diagnostic>> {
    Err(vec![Diagnostic::new(
        EQV0133,
        format!(
            "the select `{}::{}` is on an array whose elements are not packed",
            e.context, e.kind
        ),
    )])
}

/// An unpacked array type: the declared range of each unpacked dimension, outermost first, the
/// type that holds the packed element, and its width.
struct Shape {
    dims: Vec<(i64, i64)>,
    /// The type node whose member `elementType` is the packed element.
    last: NodeId,
    leaf: TypeInfo,
}

impl Shape {
    fn count(d: (i64, i64)) -> u64 {
        u64::try_from((i128::from(d.0) - i128::from(d.1)).unsigned_abs())
            .unwrap_or(u64::MAX)
            .saturating_add(1)
    }
}

/// The shape of the type that the member `key` of `holder` names, `None` if it is not an
/// unpacked array.
fn shape(ctx: &mut ExprCtx<'_>, holder: &Node, key: &str) -> R<Option<Shape>> {
    let ast = ctx.ast;
    let mut id = ctx.resolved_type(holder, key)?;
    let mut dims = Vec::new();
    let mut last = id;
    loop {
        let t = ast.node(id).map_err(|d| vec![d])?;
        if t.kind != "FixedSizeUnpackedArrayType" {
            break;
        }
        if dims.len() >= MAX_DIMS {
            return Err(vec![Diagnostic::new(
                EQV0133,
                "an array has more dimensions than the mapping follows",
            )]);
        }
        let range = match t.get("range") {
            Some(crate::ast::Value::Str(s)) => parse_range(s),
            _ => None,
        };
        let Some(range) = range else {
            return Err(vec![Diagnostic::new(
                crate::codes::EQV0104,
                "an unpacked array type lacks its range",
            )]);
        };
        dims.push(range);
        last = id;
        id = ctx.resolved_type(t, "elementType")?;
    }
    if dims.is_empty() {
        return Ok(None);
    }
    let leaf = ctx.type_node(id, 0)?;
    Ok(Some(Shape { dims, last, leaf }))
}

/// The outermost dimension of the unpacked array type `t`: the number of elements and the
/// resolved type of one element. The first element holds the most significant bits, the layout
/// of [`elements`]. `None` if `t` is no unpacked array type.
///
/// # Errors
///
/// `EQV0104` for a type without its range, and the errors of the type reading.
pub(crate) fn outer_level(ctx: &ExprCtx<'_>, t: &Node) -> R<Option<(u64, NodeId)>> {
    if t.kind != "FixedSizeUnpackedArrayType" {
        return Ok(None);
    }
    let range = match t.get("range") {
        Some(crate::ast::Value::Str(s)) => parse_range(s),
        _ => None,
    };
    let Some(range) = range else {
        return Err(vec![Diagnostic::new(
            crate::codes::EQV0104,
            "an unpacked array type lacks its range",
        )]);
    };
    let elem = ctx.resolved_type(t, "elementType")?;
    Ok(Some((Shape::count(range), elem)))
}

/// One element of an unpacked array, for the names of ports and registers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
    /// The declared name of the element: the path with the declared indices, then the declared
    /// range of the packed element (`mem[3][7:0]`).
    pub name: DeclName,
    /// The lowest bit of the element in the signal of the array.
    pub lo: u32,
    /// The number of bits of the element.
    pub width: u32,
}

/// The elements of the unpacked array that the member `type` of `holder` names, in declaration
/// order (the first element holds the most significant bits), or `None` if the type is not an
/// unpacked array. `path` is the declared name of the symbol (the last piece without
/// selectors).
///
/// Cost: `O(elements)` names.
///
/// # Errors
///
/// The errors of the type reading, `EQV0133` for more dimensions than the mapping follows.
pub fn elements(
    ctx: &mut ExprCtx<'_>,
    holder: &Node,
    path: &[NamePiece],
) -> R<Option<Vec<Element>>> {
    let Some(sh) = shape(ctx, holder, "type")? else {
        return Ok(None);
    };
    let ast = ctx.ast;
    let last = ast.node(sh.last).map_err(|d| vec![d])?;
    let leaf_sel = ctx.selectors_from(last, "elementType")?;
    let counts: Vec<u64> = sh.dims.iter().map(|d| Shape::count(*d)).collect();
    let total = counts
        .iter()
        .try_fold(1u64, |a, c| a.checked_mul(*c))
        .filter(|t| *t <= u64::from(crate::map::constant::MAX_WIDTH))
        .ok_or_else(|| {
            vec![Diagnostic::new(
                crate::codes::EQV0135,
                "an array has more elements than the mapping builds",
            )]
        })?;
    let mut out = Vec::with_capacity(usize::try_from(total).unwrap_or(0));
    for k in 0..total {
        let mut rest = k;
        let mut stride = total;
        let mut selectors = Vec::with_capacity(sh.dims.len() + leaf_sel.len());
        for (d, c) in sh.dims.iter().zip(&counts) {
            stride /= c;
            let pos = i64::try_from(rest / stride).unwrap_or(i64::MAX);
            rest %= stride;
            let index = if d.0 <= d.1 { d.0 + pos } else { d.0 - pos };
            selectors.push(Selector::Index(index));
        }
        selectors.extend(leaf_sel.iter().copied());
        let mut pieces = path.to_vec();
        if let Some(l) = pieces.last_mut() {
            l.selectors = selectors;
        }
        let lo = u32::try_from((total - 1 - k) * u64::from(sh.leaf.width)).map_err(|_| {
            vec![Diagnostic::new(
                crate::codes::EQV0135,
                "an array is wider than the mapping builds",
            )]
        })?;
        out.push(Element {
            name: DeclName::from_pieces(pieces),
            lo,
            width: sh.leaf.width,
        });
    }
    Ok(Some(out))
}

/// Whether the type that the member `type` of `holder` names is an unpacked struct, or an
/// unpacked array whose elements are (through more unpacked dimensions) unpacked structs.
fn holds_unpacked_struct(ctx: &ExprCtx<'_>, holder: &Node) -> R<bool> {
    let ast = ctx.ast;
    let mut id = ctx.resolved_type(holder, "type")?;
    for _ in 0..=MAX_DIMS {
        let t = ast.node(id).map_err(|d| vec![d])?;
        match t.kind.as_str() {
            "UnpackedStructType" => return Ok(true),
            "FixedSizeUnpackedArrayType" => id = ctx.resolved_type(t, "elementType")?,
            _ => return Ok(false),
        }
    }
    Err(vec![Diagnostic::new(
        EQV0133,
        "an array has more dimensions than the mapping follows",
    )])
}

/// The leaves of a port whose type holds an unpacked struct (an unpacked struct, or an unpacked
/// array of them), the way synthesis names the ports of such a type: one leaf for each member of
/// a struct (`s.x`), each element of an unpacked array (`a[0]`), nested, down to the packed
/// members, which keep their declared range (`s.arr[1].d[4:0]`). `None` when the type holds no
/// unpacked struct (an unpacked array of packed elements is [`elements`]).
///
/// The leaves are the bits of the signal of the port in the layout the expression rules read:
/// a member at its `bitOffset` (the first member at bit 0), the first element of an unpacked
/// array in the most significant bits. They are returned with the most significant leaf first
/// and must tile the signal exactly. Cost: `O(leaves)` names, at most one for each bit.
///
/// # Errors
///
/// The errors of the type reading, `EQV0101` for a nesting deeper than the mapping follows,
/// `EQV0139` for members whose offsets do not tile the type.
pub fn struct_leaves(
    ctx: &mut ExprCtx<'_>,
    holder: &Node,
    path: &[NamePiece],
) -> R<Option<Vec<Element>>> {
    if !holds_unpacked_struct(ctx, holder)? {
        return Ok(None);
    }
    let total = ctx.type_of(holder)?.width;
    let mut out = Vec::new();
    let mut pieces = path.to_vec();
    leaves_of(ctx, holder, "type", &mut pieces, 0, &mut out, 0)?;
    out.sort_by_key(|e| std::cmp::Reverse(e.lo));
    let mut next = total;
    for e in &out {
        if e.lo.checked_add(e.width) != Some(next) {
            return Err(vec![Diagnostic::new(
                crate::codes::EQV0139,
                format!(
                    "the members of the unpacked struct port `{}` do not cover its {total} bits \
                     one after the other",
                    holder.name
                ),
            )]);
        }
        next = e.lo;
    }
    if next != 0 {
        return Err(vec![Diagnostic::new(
            crate::codes::EQV0139,
            format!(
                "the members of the unpacked struct port `{}` do not cover its {total} bits",
                holder.name
            ),
        )]);
    }
    Ok(Some(out))
}

/// The parts of a value of the type of `holder` in the order of its stream (IEEE 1800-2023
/// 11.4.14.1), each as (lowest bit, bits): the elements of an unpacked array from the leftmost
/// one on, the members of an unpacked struct in the order of their declaration. `None` if the
/// type holds no unpacked struct: the layout of the value is its stream.
///
/// Cost: one entry for each leaf.
///
/// # Errors
///
/// The errors of the type reading, and `EQV0139` if the leaves do not cover the type.
pub(crate) fn stream_order(ctx: &mut ExprCtx<'_>, holder: &Node) -> R<Option<Vec<(u32, u32)>>> {
    if !holds_unpacked_struct(ctx, holder)? {
        return Ok(None);
    }
    let total = ctx.type_of(holder)?.width;
    let mut leaves = Vec::new();
    let mut pieces = vec![crate::map::expr::name_piece("", Vec::new())];
    leaves_of(ctx, holder, "type", &mut pieces, 0, &mut leaves, 0)?;
    let order: Vec<(u32, u32)> = leaves.iter().map(|e| (e.lo, e.width)).collect();
    let mut sorted = order.clone();
    sorted.sort_unstable();
    let mut next = 0;
    for (lo, width) in sorted {
        if lo != next {
            next = u32::MAX;
            break;
        }
        next = lo + width;
    }
    if next != total {
        return Err(vec![Diagnostic::new(
            crate::codes::EQV0139,
            format!("the members of an unpacked struct do not cover its {total} bits"),
        )]);
    }
    Ok(Some(order))
}

/// `EQV0101` for an unpacked struct port that nests deeper than the mapping follows.
fn nests_too_deep(holder: &Node) -> Vec<Diagnostic> {
    vec![Diagnostic::new(
        crate::codes::EQV0101,
        format!(
            "slang construct `{}::{}` is not supported by the equivalence RTL mapping: an \
             unpacked struct port that nests deeper than the mapping follows",
            holder.context, holder.kind
        ),
    )]
}

/// Appends the leaves of the type that the member `key` of `holder` names, at the bit `base`.
fn leaves_of(
    ctx: &mut ExprCtx<'_>,
    holder: &Node,
    key: &'static str,
    pieces: &mut Vec<NamePiece>,
    base: u32,
    out: &mut Vec<Element>,
    depth: usize,
) -> R<()> {
    let too_big = || {
        vec![Diagnostic::new(
            crate::codes::EQV0135,
            "an unpacked struct port is wider than the mapping builds",
        )]
    };
    if depth > MAX_DIMS {
        return Err(nests_too_deep(holder));
    }
    let ast = ctx.ast;
    let id = ctx.resolved_type(holder, key)?;
    let t = ast.node(id).map_err(|d| vec![d])?;
    match t.kind.as_str() {
        "UnpackedStructType" => {
            let Some(crate::ast::Value::List(items)) = t.get("members") else {
                return Err(vec![Diagnostic::new(
                    crate::codes::EQV0104,
                    "an unpacked struct type lacks its members",
                )]);
            };
            for it in items {
                let crate::ast::Value::Node(fid) = it else {
                    continue;
                };
                let f = ast.node(*fid).map_err(|d| vec![d])?;
                if f.kind != "Field" {
                    continue;
                }
                let off = match f.get("bitOffset") {
                    Some(crate::ast::Value::Num(n)) => n.parse::<u32>().ok(),
                    _ => None,
                }
                .ok_or_else(|| {
                    vec![Diagnostic::new(
                        crate::codes::EQV0104,
                        format!("the member `{}` lacks its bit offset", f.name),
                    )]
                })?;
                let at = base.checked_add(off).ok_or_else(too_big)?;
                pieces.push(crate::map::expr::name_piece(&f.name, Vec::new()));
                let r = leaves_of(ctx, f, "type", pieces, at, out, depth + 1);
                pieces.pop();
                r?;
            }
            Ok(())
        }
        "FixedSizeUnpackedArrayType" => {
            let range = match t.get("range") {
                Some(crate::ast::Value::Str(s)) => parse_range(s),
                _ => None,
            };
            let Some(range) = range else {
                return Err(vec![Diagnostic::new(
                    crate::codes::EQV0104,
                    "an unpacked array type lacks its range",
                )]);
            };
            let count = Shape::count(range);
            let elem = ctx.resolved_type(t, "elementType")?;
            let ew = ctx.type_node(elem, 0)?.width;
            for k in 0..count {
                let pos = i64::try_from(k).map_err(|_| too_big())?;
                let index = if range.0 <= range.1 {
                    range.0 + pos
                } else {
                    range.0 - pos
                };
                // The first element holds the most significant bits.
                let at = u32::try_from((count - 1 - k) * u64::from(ew))
                    .ok()
                    .and_then(|o| base.checked_add(o))
                    .ok_or_else(too_big)?;
                if let Some(last) = pieces.last_mut() {
                    last.selectors.push(Selector::Index(index));
                }
                let r = leaves_of(ctx, t, "elementType", pieces, at, out, depth + 1);
                if let Some(last) = pieces.last_mut() {
                    last.selectors.pop();
                }
                r?;
            }
            Ok(())
        }
        _ => {
            let width = ctx.type_node(id, 0)?.width;
            let mut name = pieces.clone();
            let sel = ctx.selectors_from(holder, key)?;
            if let Some(last) = name.last_mut() {
                last.selectors.extend(sel);
            }
            out.push(Element {
                name: DeclName::from_pieces(name),
                lo: base,
                width,
            });
            Ok(())
        }
    }
}

/// The value of the parameter `n` read from its printed assignment pattern, if the type of `n`
/// is an unpacked array: the first element in the most significant bits. `None` for any other
/// type.
///
/// # Errors
///
/// `EQV0107` for a text that is not an assignment pattern of the shape of the type, with the
/// elements in the form the constant reader accepts.
pub fn table(ctx: &mut ExprCtx<'_>, n: &Node, text: &str) -> R<Option<Bits4>> {
    let Some(sh) = shape(ctx, n, "type")? else {
        return Ok(None);
    };
    let target = Target {
        width: sh.leaf.width,
        signed: sh.leaf.signed,
    };
    let mut bits = Vec::new();
    table_level(text, &sh.dims, target, &mut bits)?;
    Ok(Some(Bits4::new(bits)))
}

fn refuse(text: &str, why: &str) -> Vec<Diagnostic> {
    let shown: String = text.chars().take(48).collect();
    vec![Diagnostic::new(
        EQV0107,
        format!("table `{shown}` is not an assignment pattern of the shape of its type: {why}"),
    )]
}

/// Appends the bits of the pattern `text` for the dimensions `dims`, least significant first
/// (the last element first).
fn table_level(text: &str, dims: &[(i64, i64)], leaf: Target, out: &mut Vec<Bit4>) -> R<()> {
    let Some((first, rest)) = dims.split_first() else {
        let bits = parse_int(text.trim(), leaf).map_err(|d| vec![d])?;
        out.extend(bits.bits().iter().copied());
        return Ok(());
    };
    let inner = text
        .trim()
        .strip_prefix("'{")
        .and_then(|r| r.strip_suffix('}'))
        .ok_or_else(|| refuse(text, "not `'{...}`"))?;
    let parts = split_top(inner).ok_or_else(|| refuse(text, "unbalanced braces"))?;
    if parts.len() as u64 != Shape::count(*first) {
        return Err(refuse(
            text,
            "the number of elements differs from the range",
        ));
    }
    for p in parts.iter().rev() {
        table_level(p, rest, leaf, out)?;
    }
    Ok(())
}

/// The parts of `s` split at the commas outside braces and quotes; `None` if the braces do not
/// balance.
fn split_top(s: &str) -> Option<Vec<&str>> {
    let (mut depth, mut quoted, mut start) = (0u32, false, 0usize);
    let mut parts = Vec::new();
    for (i, c) in s.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '{' if !quoted => depth += 1,
            '}' if !quoted => depth = depth.checked_sub(1)?,
            ',' if !quoted && depth == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if depth != 0 || quoted {
        return None;
    }
    parts.push(&s[start..]);
    Some(parts)
}

/// The rows of an array or packed array of rows that a read selects from.
#[derive(Clone, Copy, Debug)]
pub struct Rows {
    /// The declared left bound.
    pub left: i64,
    /// The declared right bound.
    pub right: i64,
    /// The width of one row, above 1.
    pub elem: u32,
    /// Whether the rows have x and z values.
    pub four_state: bool,
}

/// A read of one row through an index that is not a constant: one select over the rows,
/// `index == k ? row k : (rows after it)`, with the value of an index outside the array (x, 0 for
/// two-state rows) at the end. An index with an x bit reads x in every bit (IEEE 1800-2023
/// 11.5.1, p. 295): with an x bit in the index no comparison is 1, so the select ends in the
/// value for no match, all x, and the merge of any row with all x is x in every bit. For
/// two-state rows the index with an x bit reads x in every bit as well (a deviation from the same
/// clause, see the semantics page): the result is marked x by `index_x` (below).
///
/// When the rows cover every value of the index type, no defined index is outside the array. Then the
/// read is a tree of choices on the bits of the index (`row_tree`), and an index that
/// may be x (four-state rows) gets an explicit guard: the result is xored with `index_x` in every bit, where
/// `index_x = ^index ^ ^index` is 0 for a defined index and x for an index with an x bit. The
/// four-state value is the same; there is no x constant that the zero latch prune
/// of the search would have to take as reachable.
///
/// Cost: for `N` rows of `W` bits, four nodes for each row (a slice, a constant, a comparison and
/// a mux), or two in a tree: `O(N)` nodes, `O(N * W)` bits, which blast to `O(N * W + N * log
/// N)` gates; the dynamic slice it replaces blasts to `O(W * N * W)` gates.
///
/// # Errors
///
/// The errors of the signal builders.
pub fn select_read(
    ctx: &mut ExprCtx<'_>,
    value: SigId,
    rows: &Rows,
    idx: SigId,
    idx_signed: bool,
) -> R<SigId> {
    let defined = ctx.is_defined(idx);
    let fill = crate::map::expr::start_bit(
        ctx.rules,
        rows.four_state,
        crate::map::expr::ZeroSite::Array,
    );
    let iw = ctx.width(idx);
    let count = (i128::from(rows.left) - i128::from(rows.right)).unsigned_abs() + 1;
    let index_at = |pos: u128| {
        if rows.left >= rows.right {
            i128::from(rows.right) + i128::try_from(pos).unwrap_or(0)
        } else {
            i128::from(rows.right) - i128::try_from(pos).unwrap_or(0)
        }
    };
    let by_index = covers_index(count, iw, idx_signed, index_at);
    let covered = by_index.is_some();
    let row = |ctx: &mut ExprCtx<'_>, pos: u128| {
        let lo = u32::try_from(pos * u128::from(rows.elem)).map_err(|_| {
            vec![Diagnostic::new(
                crate::codes::EQV0135,
                "an array is wider than the mapping builds",
            )]
        })?;
        let width = rows.elem;
        ctx.emit(Op::Slice { lo, width }, &[value], width)
    };
    let out = if let Some(by_index) = by_index {
        let level = by_index.into_iter().map(|pos| row(ctx, pos));
        let level = level.collect::<R<Vec<SigId>>>()?;
        row_tree(ctx, level, idx, rows.elem)?
    } else {
        let mut out = ctx.constant(Bits4::repeat(fill, rows.elem))?;
        // From the last row to the first, so that the first row is the outermost select.
        for pos in (0..count).rev() {
            let Some(bits) = index_const(index_at(pos), iw, idx_signed) else {
                continue;
            };
            let row = row(ctx, pos)?;
            let key = ctx.constant(bits)?;
            let hit = ctx.emit(Op::Eq, &[idx, key], 1)?;
            out = ctx.emit(
                Op::Mux {
                    form: SelectForm::Cond,
                },
                &[hit, row, out],
                rows.elem,
            )?;
        }
        out
    };
    // The guard also for an index the mapping takes as defined (a top input): the four-state
    // function stays that of the select with the value for no match. Two-state rows need it
    // only for an index that may be x, because the merge of equal rows would hide the x.
    if (covered && rows.four_state) || (!rows.four_state && !defined) {
        let parity = ctx.emit(Op::RedXor, &[idx], 1)?;
        let index_x = ctx.emit(Op::Xor, &[parity, parity], 1)?;
        let mask = ctx.emit(Op::Repl(rows.elem), &[index_x], rows.elem)?;
        let marked = ctx.emit(Op::Xor, &[out, mask], rows.elem)?;
        // Two-state rows keep the x of the index too (the conversion rule of the semantics
        // page).
        #[cfg(feature = "mutation-controls")]
        if !rows.four_state
            && ctx.rules.mutation() == Some(sc_equiv_model::rules::Mutation::XIndexReadsZero)
        {
            return ctx.emit(Op::TwoState, &[marked], rows.elem);
        }
        return Ok(marked);
    }
    Ok(out)
}

/// The row that `idx` names, of the rows `level` for each value of it in ascending order: a tree of
/// choices on the bits of the index, the lowest one at the rows.
///
/// For a defined index this is what a select over `index == k` gives. A select of `N` rows is a chain that is `N`
/// choices deep and has no signal in common with the tree that an implementation reads its memory with,
/// so the proof that the two agree takes a time that grows with `N * N`.
fn row_tree(ctx: &mut ExprCtx<'_>, mut level: Vec<SigId>, idx: SigId, width: u32) -> R<SigId> {
    for lo in 0..ctx.width(idx) {
        let bit = ctx.emit(Op::Slice { lo, width: 1 }, &[idx], 1)?;
        let form = SelectForm::Cond;
        let pairs = level.chunks(2);
        let up = pairs.map(|p| ctx.emit(Op::Mux { form }, &[bit, p[1], p[0]], width));
        level = up.collect::<R<_>>()?;
    }
    Ok(level[0])
}

/// The row for each value of an index of `width` bits, in ascending order, when the `count` rows, row `pos`
/// at index `index_at(pos)`, hold every value: the first one for a value that comes again. Only an index of at
/// most 20 bits is checked (a larger one counts as not covered); the cost is `O(count)`.
fn covers_index(
    count: u128,
    width: u32,
    signed: bool,
    index_at: impl Fn(u128) -> i128,
) -> Option<Vec<u128>> {
    if width > 20 || count < 1u128 << width {
        return None;
    }
    let mut at = vec![None; 1usize << width];
    for pos in 0..count {
        let Some(bits) = index_const(index_at(pos), width, signed) else {
            continue;
        };
        let v = bits.bits().iter().enumerate().fold(0usize, |acc, (i, b)| {
            acc | (usize::from(*b == Bit4::One) << i)
        });
        at[v].get_or_insert(pos);
    }
    at.into_iter().collect()
}
