//! The reader of the slang AST JSON text.
//!
//! The text is what the `--ast-json` mode of the slang worker writes: slang's own serializer
//! output with source information and detailed types, object addresses renumbered. The reader
//! never sees the exchange of the synthesis frontend.
//!
//! Cost, for a file of `n` bytes:
//!
//! 1. A linear pre-scan of the raw bytes counts `[` and `{` nesting outside strings and refuses
//!    a depth above [`MAX_DEPTH`] (`EQV0106`) before the parser sees the input. The parser then
//!    runs without its own recursion limit (`serde_json` feature `unbounded_depth`) on a thread
//!    (the input is copied once for it) whose stack holds [`MAX_DEPTH`] levels, so no input overflows the stack. `serde_stacker`
//!    was not needed: the cap is a refusal with a code, and the thread is one allocation of
//!    address space that the system commits only as far as the file nests.
//! 2. `serde_json` builds a value tree (`O(n)` time, a small multiple of `n` bytes of memory
//!    while it lives), which is converted once into the node arena of [`Ast`] and dropped. The
//!    peak is the file bytes, the value tree and the arena together.
//! 3. Links are resolved in a second pass over the arena through a hash map from address to
//!    node (`O(nodes + links)`; the map is only looked up, never iterated).
//!
//! No step is quadratic. A count read from the file never sizes an allocation: vectors grow as
//! elements are read.

use std::collections::{BTreeMap, HashMap};

use sc_api::coverage::{Construct, Support};
use sc_api::diag::Diagnostic;
use serde::Deserialize;
use serde_json::Value as Json;

use crate::ast::{Ast, Link, Node, NodeId, Span, Value};
use crate::codes::{EQV0101, EQV0102, EQV0104, EQV0105, EQV0106, EQV0107};

/// The structural kinds the reader needs, as `Supported` rows (context: the enum, name: the
/// value). The other kinds are read into the arena too and marked `refused`.
pub const SUPPORTED: &[Construct] = sc_api::construct_table! {
    Supported("SymbolKind", "the root of the design"; "Root");
    Supported("SymbolKind", "a compilation unit, no members are mapped from it"; "CompilationUnit");
    Supported("SymbolKind", "a top or child instance"; "Instance");
    Supported("SymbolKind", "the body of an instance"; "InstanceBody");
    Supported("SymbolKind", "a module definition of the `definitions` array"; "Definition");
};

/// The deepest nesting of `[` and `{` the reader accepts.
pub const MAX_DEPTH: usize = 8192;

/// The stack of the parser thread: [`MAX_DEPTH`] levels at well above the frame size of the
/// parser and of the conversion. The system commits the pages that are used only.
const STACK_BYTES: usize = 256 << 20;

/// The most diagnostics of one kind a failed read lists.
const MAX_LISTED: usize = 16;

/// The enums a node without an address can have its `kind` in, in the order they are tried. A
/// node with an address is a symbol (`SymbolKind`). A value that more than one enum has
/// (`Conditional`, `Case`) is read as the first enum here; a mapping rule only walks the
/// children of a parent it supports, so the context of a refused parent never matters.
const NODE_ENUMS: &[&str] = &[
    "StatementKind",
    "ExpressionKind",
    "TimingControlKind",
    "PatternKind",
    "ConstraintKind",
    "AssertionExprKind",
    "BinsSelectExprKind",
    "ProdKind",
    "SymbolKind",
];

/// The members that hold `"<address> <name>"`: those the worker renumbers (`slang-settings.md`).
const LINK_MEMBERS: &[&str] = &[
    "symbol",
    "member",
    "package",
    "internalSymbol",
    "target",
    "subroutine",
    "primitiveType",
    "pathSource",
    "pathDest",
    "modport",
    "loopVariable",
    "instance",
    "import",
    "ifaceInstance",
    "genericClass",
    "formal",
    "firstProduction",
    "field",
    "definition",
    "defaultNetType",
    "coverpoint",
    "checker",
    "body",
    "block",
    "baseGroup",
    "type",
    "baseType",
    "elementType",
    "indexType",
    "returnType",
    "targetType",
    "netType",
];

/// The link members whose target slang writes into the file when the node is a member of an
/// instance body: the internal symbol of a port, the definition of a body, the body of an
/// instance. The others can name a symbol that slang does not write: a built-in net type
/// (`defaultNetType`), the variable of a generate loop (`symbol` in the loop expressions), the
/// interface instance or modport of a port, a type or a primitive. Inside `connections` no link
/// is strict: slang writes the body of identical instances once, and the port of a second
/// instance links into the body it does not write.
const STRICT_LINKS: &[&str] = &["internalSymbol", "definition", "body"];

/// The members that hold a constant in slang's printed form.
const CONSTANT_MEMBERS: &[&str] = &["value", "constant"];

/// The position of the first byte at which the nesting of `[` and `{` outside strings is deeper
/// than `cap`. One pass over the bytes, no allocation.
#[must_use]
pub fn nesting_exceeds(json: &[u8], cap: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (at, &b) in json.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                if depth > cap {
                    return Some(at);
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    None
}

/// Reads the AST JSON of the worker's `--ast-json` mode.
///
/// On success the notes are the refusals the mapping meets if it reaches a construct it does not
/// support: one `EQV0101` per refused kind, with the first position and the count. The reader
/// itself reads every kind of the inventory; the mapping decides what it walks.
///
/// # Errors
///
/// `EQV0106` if the nesting is above [`MAX_DEPTH`] (checked before the text is parsed),
/// `EQV0104` if the text is not what the serializer writes, `EQV0102` for a kind that is not in
/// the inventory of the pinned slang, `EQV0105` for a link to a symbol the file must hold and
/// does not, `EQV0107` for a constant that is not in slang's printed form.
pub fn read(json: &[u8]) -> Result<(Ast, Vec<Diagnostic>), Vec<Diagnostic>> {
    if let Some(at) = nesting_exceeds(json, MAX_DEPTH) {
        return Err(vec![Diagnostic::new(
            EQV0106,
            format!("the slang AST JSON nests deeper than {MAX_DEPTH} levels at byte {at}"),
        )]);
    }
    // The parser needs a stack for the deepest nesting. The thread is joined before `read`
    // returns, so the result does not depend on scheduling; the input is copied once because a
    // thread that is not scoped needs its own bytes.
    let owned = json.to_vec();
    let spawned = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || parse(&owned))
        .map(std::thread::JoinHandle::join);
    match spawned {
        Ok(Ok(result)) => result,
        // A panic of the reader is a bug that the caller must see.
        Ok(Err(panic)) => std::panic::resume_unwind(panic),
        Err(e) => Err(vec![Diagnostic::new(
            EQV0106,
            format!("cannot get the stack to read the slang AST JSON: {e}"),
        )]),
    }
}

fn malformed(message: impl Into<String>) -> Vec<Diagnostic> {
    vec![Diagnostic::new(EQV0104, message)]
}

fn parse(json: &[u8]) -> Result<(Ast, Vec<Diagnostic>), Vec<Diagnostic>> {
    let mut de = serde_json::Deserializer::from_slice(json);
    de.disable_recursion_limit();
    let value = Json::deserialize(&mut de)
        .map_err(|e| malformed(format!("the slang AST JSON does not parse: {e}")))?;
    de.end()
        .map_err(|e| malformed(format!("the slang AST JSON has text after its end: {e}")))?;
    let Json::Object(mut top) = value else {
        return Err(malformed("the slang AST JSON is not an object"));
    };
    let design = top
        .remove("design")
        .ok_or_else(|| malformed("the slang AST JSON has no member `design`"))?;
    let definitions = top
        .remove("definitions")
        .ok_or_else(|| malformed("the slang AST JSON has no member `definitions`"))?;
    let Json::Array(definitions) = definitions else {
        return Err(malformed("`definitions` is not an array"));
    };
    let mut b = Builder::default();
    let Value::Node(root) = b.value("design", design).map_err(|d| vec![d])? else {
        return Err(malformed("`design` is not a node"));
    };
    if b.nodes[root.index()].kind != "Root" {
        return Err(malformed("`design` is not the node `Root`"));
    }
    let mut defs = Vec::new();
    for d in definitions {
        match b.value("definitions", d).map_err(|e| vec![e])? {
            Value::Node(id) => defs.push(id),
            _ => return Err(malformed("an entry of `definitions` is not a node")),
        }
    }
    b.resolve()?;
    let notes = b.notes();
    Ok((
        Ast {
            root,
            definitions: defs,
            files: b.files,
            nodes: b.nodes,
        },
        notes,
    ))
}

/// The arena under construction.
#[derive(Default)]
struct Builder {
    nodes: Vec<Node>,
    files: Vec<String>,
    file_index: HashMap<String, u32>,
    by_addr: HashMap<u64, NodeId>,
    /// True while the value of a member `connections` is read.
    in_connections: bool,
    /// Refused kinds: the count and the first position. Ordered for the notes.
    refused: BTreeMap<(&'static str, String), (u64, Option<Span>)>,
}

impl Builder {
    fn file(&mut self, path: &str) -> Result<u32, Diagnostic> {
        if let Some(&i) = self.file_index.get(path) {
            return Ok(i);
        }
        let i = u32::try_from(self.files.len())
            .map_err(|_| Diagnostic::new(EQV0104, "too many source files"))?;
        self.files.push(path.to_owned());
        self.file_index.insert(path.to_owned(), i);
        Ok(i)
    }

    fn value(&mut self, key: &str, v: Json) -> Result<Value, Diagnostic> {
        Ok(match v {
            Json::Null => Value::Null,
            Json::Bool(b) => Value::Bool(b),
            Json::Number(n) => Value::Num(n.to_string()),
            Json::String(s) => string_value(key, s, self.in_connections)?,
            Json::Array(items) => {
                let mut out = Vec::new();
                for item in items {
                    out.push(self.value(key, item)?);
                }
                Value::List(out)
            }
            Json::Object(map) => {
                if map.get("kind").is_some_and(Json::is_string) {
                    Value::Node(self.node(map)?)
                } else {
                    let mut out = Vec::new();
                    for (k, item) in map {
                        let v = self.value(&k, item)?;
                        out.push((k, v));
                    }
                    Value::Obj(out)
                }
            }
        })
    }

    #[allow(clippy::too_many_lines, reason = "one pass over the members of a node")]
    fn node(&mut self, map: serde_json::Map<String, Json>) -> Result<NodeId, Diagnostic> {
        let mut kind = String::new();
        let mut name = String::new();
        let mut addr = None;
        let mut pos = Position::default();
        let mut rest = Vec::new();
        for (k, v) in map {
            match (k.as_str(), v) {
                ("kind", Json::String(s)) => kind = s,
                ("name", Json::String(s)) => name = s,
                ("addr", v) => {
                    addr = Some(
                        v.as_u64()
                            .ok_or_else(|| Diagnostic::new(EQV0104, "`addr` is not a count"))?,
                    );
                }
                ("name", _) => return Err(Diagnostic::new(EQV0104, "`name` is not a string")),
                (
                    "source_file"
                    | "source_file_start"
                    | "source_file_end"
                    | "source_line"
                    | "source_line_start"
                    | "source_line_end"
                    | "source_column"
                    | "source_column_start"
                    | "source_column_end",
                    v,
                ) => pos.set(&k, &v)?,
                (_, v) => rest.push((k, v)),
            }
        }
        if let Some(a) = addr
            && let Some(&seen) = self.by_addr.get(&a)
        {
            // The same symbol or type written again (a type is written in full at each use).
            return if self.nodes[seen.index()].kind == kind {
                Ok(seen)
            } else {
                Err(Diagnostic::new(
                    EQV0104,
                    format!(
                        "one address names `{kind}` and `{}`",
                        self.nodes[seen.index()].kind
                    ),
                ))
            };
        }
        let (context, support) = classify(&kind, addr.is_some())?;
        let span = match pos.finish()? {
            Some((file, a, b, c, d)) => Some(Span {
                file: self.file(&file)?,
                line: a,
                column: b,
                end_line: c,
                end_column: d,
            }),
            None => None,
        };
        let refused = !matches!(support, Support::Supported | Support::Ignored);
        if refused {
            let e = self
                .refused
                .entry((context, kind.clone()))
                .or_insert((0, span));
            e.0 += 1;
        }
        let id = NodeId(
            u32::try_from(self.nodes.len())
                .map_err(|_| Diagnostic::new(EQV0104, "too many nodes"))?,
        );
        self.nodes.push(Node {
            context,
            kind,
            name,
            span,
            refused,
            addr,
            fields: Vec::new(),
        });
        if let Some(a) = addr {
            self.by_addr.insert(a, id);
        }
        let mut fields = Vec::new();
        for (k, v) in rest {
            let outer = self.in_connections;
            self.in_connections |= k == "connections";
            let v = self.value(&k, v);
            self.in_connections = outer;
            fields.push((k, v?));
        }
        self.nodes[id.index()].fields = fields;
        Ok(id)
    }

    /// Points every link at its node; a strict link without a node is `EQV0105`.
    fn resolve(&mut self) -> Result<(), Vec<Diagnostic>> {
        let by_addr = std::mem::take(&mut self.by_addr);
        let mut failures = Vec::new();
        let mut total = 0usize;
        for node in &mut self.nodes {
            let owner = format!("{}::{} `{}`", node.context, node.kind, node.name);
            for (key, v) in &mut node.fields {
                resolve_value(key, v, &by_addr, &owner, &mut failures, &mut total);
            }
        }
        self.by_addr = by_addr;
        if failures.is_empty() {
            return Ok(());
        }
        if total > failures.len() {
            failures.push(Diagnostic::new(
                EQV0105,
                format!(
                    "{} further links name no symbol of the file",
                    total - failures.len()
                ),
            ));
        }
        Err(failures)
    }

    fn notes(&self) -> Vec<Diagnostic> {
        self.refused
            .iter()
            .map(|((context, kind), (count, span))| {
                let at = span.map_or_else(String::new, |s| {
                    format!(
                        " at {}:{}:{}",
                        self.files.get(s.file as usize).map_or("?", String::as_str),
                        s.line,
                        s.column
                    )
                });
                Diagnostic::new(
                    EQV0101,
                    format!(
                        "slang construct `{context}::{kind}` is not supported by the equivalence \
                         RTL mapping (read {}{at})",
                        sc_api::coverage::times(*count)
                    ),
                )
            })
            .collect()
    }
}

/// The enum of a kind and how the mapping treats it. A symbol (a node with an address) is read in
/// `SymbolKind`; others in the first enum of [`NODE_ENUMS`] that has the value.
fn classify(kind: &str, symbol: bool) -> Result<(&'static str, Support), Diagnostic> {
    let order: &[&str] = if symbol { &["SymbolKind"] } else { NODE_ENUMS };
    for &context in order {
        if let Some(s) = crate::constructs::support(context, kind) {
            return Ok((context, s));
        }
    }
    // The error names the kind through the construct table, which says it is not in the inventory.
    let tried = order.first().copied().unwrap_or("SymbolKind");
    match crate::constructs::check(tried, kind) {
        Err(d) if d.code().as_str() == EQV0102.as_str() => Err(d),
        _ => Err(Diagnostic::new(
            EQV0102,
            format!("`{kind}` is not a kind of the pinned slang inventory"),
        )),
    }
}

/// File, line, column, end line and end column.
type Located = (String, u32, u32, u32, u32);

/// The source position members of a node, collected until the node is complete.
#[derive(Default)]
struct Position {
    file: Option<String>,
    line: Option<u32>,
    column: Option<u32>,
    end_line: Option<u32>,
    end_column: Option<u32>,
    any: bool,
}

impl Position {
    fn set(&mut self, key: &str, v: &Json) -> Result<(), Diagnostic> {
        self.any = true;
        let bad = || Diagnostic::new(EQV0104, format!("`{key}` is not in the form slang writes"));
        match key {
            "source_file" | "source_file_start" => {
                self.file = Some(v.as_str().ok_or_else(bad)?.to_owned());
            }
            "source_file_end" => {
                v.as_str().ok_or_else(bad)?;
            }
            _ => {
                let n = v
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(bad)?;
                match key {
                    "source_line" | "source_line_start" => self.line = Some(n),
                    "source_column" | "source_column_start" => self.column = Some(n),
                    "source_line_end" => self.end_line = Some(n),
                    _ => self.end_column = Some(n),
                }
            }
        }
        Ok(())
    }

    /// The span, `None` if the node has no position members, an error if it has only some.
    fn finish(self) -> Result<Option<Located>, Diagnostic> {
        if !self.any {
            return Ok(None);
        }
        match (self.file, self.line, self.column) {
            (Some(f), Some(l), Some(c)) => Ok(Some((
                f,
                l,
                c,
                self.end_line.unwrap_or(l),
                self.end_column.unwrap_or(c),
            ))),
            _ => Err(Diagnostic::new(
                EQV0104,
                "a node has some of its source position members, not file, line and column",
            )),
        }
    }
}

/// The value of a string member: a link, a constant or plain text.
fn string_value(key: &str, s: String, in_connections: bool) -> Result<Value, Diagnostic> {
    if LINK_MEMBERS.contains(&key) {
        let digits = s.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && s.as_bytes().get(digits) == Some(&b' ') {
            let addr = s[..digits].parse::<u64>().map_err(|_| {
                Diagnostic::new(EQV0104, format!("the address of `{key}` is too large"))
            })?;
            return Ok(Value::Link(Link {
                addr,
                strict: STRICT_LINKS.contains(&key) && !in_connections,
                name: s[digits + 1..].to_owned(),
                target: None,
            }));
        }
    }
    if CONSTANT_MEMBERS.contains(&key) {
        if !is_printed_constant(&s) {
            return Err(Diagnostic::new(
                EQV0107,
                format!("`{key}` holds `{s}`, which is not a constant in the form slang prints"),
            ));
        }
        return Ok(Value::Const(s));
    }
    Ok(Value::Str(s))
}

fn resolve_value(
    key: &str,
    v: &mut Value,
    by_addr: &HashMap<u64, NodeId>,
    owner: &str,
    failures: &mut Vec<Diagnostic>,
    total: &mut usize,
) {
    match v {
        Value::Link(l) => {
            l.target = by_addr.get(&l.addr).copied();
            if l.target.is_none() && l.strict {
                *total += 1;
                if failures.len() < MAX_LISTED {
                    failures.push(Diagnostic::new(
                        EQV0105,
                        format!(
                            "`{key}` of {owner} links to `{}`, which the file does not hold",
                            l.name
                        ),
                    ));
                }
            }
        }
        Value::List(items) => {
            for i in items {
                resolve_value(key, i, by_addr, owner, failures, total);
            }
        }
        Value::Obj(items) => {
            for (k, i) in items {
                resolve_value(k, i, by_addr, owner, failures, total);
            }
        }
        _ => {}
    }
}

/// True if `s` is a constant in a form slang prints: a decimal integer, a real, a based literal
/// with the digits of its base (`4'b10x1`, `-4'sd8`, `'hff`), an unbased unsized literal (`'1`),
/// a time (`10ns`), a quoted string, `null`, `$`, `<unset>` (a value slang did not evaluate), or
/// an assignment pattern `'{c, c, ...}` of such constants.
#[must_use]
pub fn is_printed_constant(s: &str) -> bool {
    if matches!(s, "null" | "$" | "<unset>") {
        return true;
    }
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        return true;
    }
    if let Some(inner) = s.strip_prefix("'{").and_then(|r| r.strip_suffix('}')) {
        return split_top(inner)
            .is_some_and(|parts| parts.iter().all(|p| is_printed_constant(p.trim())));
    }
    let unsigned = s.strip_prefix('-').unwrap_or(s);
    if let Some(rest) = unsigned.strip_prefix('\'') {
        return (s.len() == unsigned.len() && matches!(rest, "0" | "1" | "x" | "X" | "z" | "Z"))
            || based(rest);
    }
    if let Some(at) = unsigned.find('\'') {
        let (size, rest) = unsigned.split_at(at);
        return !size.is_empty()
            && size.bytes().all(|b| b.is_ascii_digit())
            && size.bytes().any(|b| b != b'0')
            && based(&rest[1..]);
    }
    if unsigned.is_empty() {
        return false;
    }
    if unsigned.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    is_real(unsigned) || is_time(unsigned)
}

/// The parts of `s` between the commas outside braces and quotes; an empty text has no parts.
/// `None` if the braces or quotes do not close.
fn split_top(s: &str) -> Option<Vec<&str>> {
    if s.trim().is_empty() {
        return Some(Vec::new());
    }
    let mut parts = Vec::new();
    let (mut depth, mut start, mut quoted, mut escaped) = (0usize, 0usize, false, false);
    for (at, c) in s.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            '{' => depth += 1,
            '}' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                parts.push(&s[start..at]);
                start = at + 1;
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

/// `[sS]?[bBoOdDhH]<digits>`.
fn based(s: &str) -> bool {
    let s = s.strip_prefix(['s', 'S']).unwrap_or(s);
    let mut chars = s.chars();
    let Some(base) = chars.next() else {
        return false;
    };
    let digits = chars.as_str();
    if digits.is_empty() {
        return false;
    }
    let unknown = |c: char| matches!(c, 'x' | 'X' | 'z' | 'Z' | '?');
    let ok = |c: char| {
        c == '_'
            || unknown(c)
            || match base {
                'b' | 'B' => matches!(c, '0' | '1'),
                'o' | 'O' => ('0'..='7').contains(&c),
                'd' | 'D' => c.is_ascii_digit(),
                _ => c.is_ascii_hexdigit(),
            }
    };
    if !matches!(base, 'b' | 'B' | 'o' | 'O' | 'd' | 'D' | 'h' | 'H') {
        return false;
    }
    digits.chars().all(ok) && digits.chars().any(|c| c != '_')
}

/// `<digits>.<digits>`, with an optional exponent, or `<digits>e<exponent>`.
fn is_real(s: &str) -> bool {
    let (mantissa, exponent) = match s.find(['e', 'E']) {
        Some(at) => (&s[..at], Some(&s[at + 1..])),
        None => (s, None),
    };
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = match mantissa.split_once('.') {
        Some((a, b)) => digits(a) && digits(b),
        None => exponent.is_some() && digits(mantissa),
    };
    let exponent_ok = exponent.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)));
    mantissa_ok && exponent_ok && (mantissa.contains('.') || exponent.is_some())
}

/// `<number><unit>` with the units of IEEE 1800-2023 5.8.
fn is_time(s: &str) -> bool {
    for unit in ["fs", "ps", "ns", "us", "ms", "s"] {
        if let Some(n) = s.strip_suffix(unit) {
            return !n.is_empty()
                && n.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && n.bytes().any(|b| b.is_ascii_digit());
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_in_printed_form() {
        for ok in [
            "0",
            "-3",
            "4'b10x1",
            "8'd0",
            "'1",
            "'hFF",
            "12'sh0f_f",
            "2.5",
            "1e9",
            "1.5E-3",
            "10ns",
            "\"abc\"",
            "null",
            "4'bzzzz",
            "32'd4294967295",
            "-4'sd8",
            "<unset>",
            "'{}",
            "'{8'd1,8'd2}",
            "'{1'b1,'{2'd3,\"a,b\"}}",
        ] {
            assert!(is_printed_constant(ok), "{ok}");
        }
        for bad in [
            "", "-", "4'b102", "4'q1", "'", "0x10", "abc", "4'", "'b", "1.", ".5", "e5", "'2",
            "8'o9", "0'b1", "1'b_", "-null", "-'1", "'{8'd1", "'{8'd1,}", "'{8'q1}", "'{\"a}",
            "<unset", "-",
        ] {
            assert!(!is_printed_constant(bad), "{bad}");
        }
    }

    #[test]
    fn nesting_ignores_strings_and_escapes() {
        assert_eq!(nesting_exceeds(b"[[[", 2), Some(2));
        assert_eq!(nesting_exceeds(b"[\"[[[[\"]", 2), None);
        // An escaped quote does not end the string.
        assert_eq!(nesting_exceeds(b"[\"\\\"[[[[\"]", 2), None);
        // A backslash escaped before the quote does.
        assert_eq!(nesting_exceeds(b"[\"\\\\\"[[", 2), Some(6));
        assert_eq!(nesting_exceeds(b"[[]][[]]", 2), None);
    }
}
