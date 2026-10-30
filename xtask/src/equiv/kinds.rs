//! `cargo xtask equiv kinds`: the inventory of the enumerated values of the pinned slang that
//! the AST serializer can write.
//!
//! The inventory has one row per value: `enum`, `value`, `header`, after a comment line that
//! records the slang commit and a header line. It is read from the package root of the slang
//! named by the tool manifest:
//!
//! - every `SLANG_ENUM(<Enum>, <MACRO>)` and `SLANG_ENUM_SIZED`, and every `enum class` (also
//!   nested ones and the `SLANG_BITMASK` flag types) in the headers under `include/slang/ast/`,
//!   `include/slang/numeric/` and `include/slang/analysis/`, and in
//!   `include/slang/parsing/KnownSystemName.h`; `header` is relative to `include/slang/`;
//! - the system subroutine names (`SystemSubroutine`, `$name`). The headers do not list them:
//!   they are string literals of the library, so they are read from the object file
//!   `KnownSystemName.cpp.o` inside `lib/libsvlang.a` (every literal that is `$` followed by
//!   identifier characters; `header` is `lib/libsvlang.a:KnownSystemName.cpp.o`).

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// The inventory file, relative to the workspace root.
const OUT: &str = "crates/sc-equiv-rtl/data/slang-kinds.tsv";
/// The header line of the file.
const HEADER_LINE: &str = "enum\tvalue\theader\n";
/// The prefix of the line that records the slang commit.
const PIN_PREFIX: &str = "# slang ";
/// Directories under `include/slang/` whose headers are read.
const DIRS: &[&str] = &["ast", "numeric", "analysis"];
/// Single headers under `include/slang/` that are read.
const FILES: &[&str] = &["parsing/KnownSystemName.h"];
/// The archive member that holds the system subroutine names.
const NAMES_MEMBER: &str = "KnownSystemName.cpp.o";
/// The enum of the system subroutine names.
const NAMES_ENUM: &str = "SystemSubroutine";
/// The `header` column of the system subroutine names.
const NAMES_HEADER: &str = "lib/libsvlang.a:KnownSystemName.cpp.o";

/// One value of one enum.
#[derive(Debug, PartialEq, Eq)]
pub struct Row {
    pub enum_name: String,
    pub value: String,
    pub header: String,
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The leading identifier of `s`.
fn ident(s: &str) -> &str {
    let end = s.find(|c| !is_ident(c)).unwrap_or(s.len());
    &s[..end]
}

/// The values `x(Name)` of a macro body, where `x` is the macro parameter.
fn macro_values(param: &str, body: &str) -> Vec<String> {
    let needle = format!("{param}(");
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(at) = rest.find(&needle) {
        let glued = rest[..at].chars().next_back().is_some_and(is_ident);
        let after = &rest[at + needle.len()..];
        let Some(end) = after.find(')') else { break };
        if !glued {
            let name = after[..end].trim();
            if !name.is_empty() {
                out.push(name.to_owned());
            }
        }
        rest = &after[end..];
    }
    out
}

/// The text of a line without its `//` comment.
fn code(line: &str) -> &str {
    line.find("//").map_or(line, |at| &line[..at])
}

/// The `SLANG_ENUM` and `SLANG_ENUM_SIZED` enums of one header.
fn macro_enums(header: &str, text: &str) -> Result<Vec<Row>> {
    // The latest definition of each macro, by name.
    let mut defs: Vec<(String, Vec<String>)> = Vec::new();
    let mut rows = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let line = code(line).trim();
        if let Some(rest) = line.strip_prefix("#define ") {
            let mut logical = rest.trim_end().to_owned();
            let mut more = logical.ends_with('\\');
            while more {
                let Some(next) = lines.next() else { break };
                let next = code(next).trim_end();
                more = next.ends_with('\\');
                logical.push(' ');
                logical.push_str(next.trim_end_matches('\\'));
            }
            let Some((name, tail)) = logical.split_once('(') else {
                continue;
            };
            let Some((param, body)) = tail.split_once(')') else {
                continue;
            };
            let values = macro_values(param.trim(), body);
            if !values.is_empty() {
                defs.retain(|(n, _)| n != name.trim());
                defs.push((name.trim().to_owned(), values));
            }
        } else if let Some(args) = line
            .strip_prefix("SLANG_ENUM_SIZED(")
            .or_else(|| line.strip_prefix("SLANG_ENUM("))
        {
            let args = args.trim_end().trim_end_matches(')');
            let parts: Vec<&str> = args.split(',').map(str::trim).collect();
            let sized = line.starts_with("SLANG_ENUM_SIZED(");
            if parts.len() != if sized { 3 } else { 2 } {
                bail!("{header}: cannot read `{line}`");
            }
            let macro_name = parts[parts.len() - 1];
            let Some((_, values)) = defs.iter().find(|(n, _)| n == macro_name) else {
                bail!("{header}: `{line}` uses the macro {macro_name}, which is not defined above");
            };
            for v in values {
                rows.push(Row {
                    enum_name: parts[0].to_owned(),
                    value: v.clone(),
                    header: header.to_owned(),
                });
            }
        }
    }
    Ok(rows)
}

/// The `enum class` definitions of one header, nested ones included. A forward declaration has
/// no body and gives no row.
fn enum_classes(header: &str, text: &str) -> Vec<Row> {
    let stripped: String = text.lines().map(|l| code(l).to_owned() + "\n").collect();
    let mut rows = Vec::new();
    let mut rest = stripped.as_str();
    while let Some(at) = rest.find("enum class ") {
        let glued = rest[..at].chars().next_back().is_some_and(is_ident);
        let after = &rest[at + "enum class ".len()..];
        rest = after;
        if glued {
            continue;
        }
        let decl_end = after.find(['{', ';']).unwrap_or(after.len());
        if !after[decl_end..].starts_with('{') {
            continue;
        }
        let decl = after[..decl_end].trim();
        let decl = decl
            .strip_prefix("SLANG_EXPORT")
            .map_or(decl, str::trim_start);
        let name = ident(decl);
        let Some(close) = after[decl_end..].find('}') else {
            continue;
        };
        let body = &after[decl_end + 1..decl_end + close];
        for piece in body.split(',') {
            let value = ident(piece.trim());
            if !name.is_empty() && !value.is_empty() {
                rows.push(Row {
                    enum_name: name.to_owned(),
                    value: value.to_owned(),
                    header: header.to_owned(),
                });
            }
        }
    }
    rows
}

/// The enumerated values of one header: the macro enums, then the `enum class` types.
pub fn parse_header(header: &str, text: &str) -> Result<Vec<Row>> {
    let mut rows = macro_enums(header, text)?;
    rows.extend(enum_classes(header, text));
    Ok(rows)
}

/// The `.h` files under `dir`, sorted by path.
fn headers(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("cannot read {}", dir.display()))?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<_>>()?;
    entries.sort();
    for p in entries {
        if p.is_dir() {
            headers(&p, out)?;
        } else if p.extension().is_some_and(|x| x == "h") {
            out.push(p);
        }
    }
    Ok(())
}

/// The rows of the headers under `include_dir` (`include/slang`): the directories and files
/// named above, in that order.
pub fn collect(include_dir: &Path) -> Result<Vec<Row>> {
    let mut files = Vec::new();
    for d in DIRS {
        headers(&include_dir.join(d), &mut files)?;
    }
    files.extend(FILES.iter().map(|f| include_dir.join(f)));
    let mut rows = Vec::new();
    for f in files {
        let rel = f
            .strip_prefix(include_dir)
            .with_context(|| format!("{} is not under {}", f.display(), include_dir.display()))?
            .to_string_lossy()
            .into_owned();
        let text =
            fs::read_to_string(&f).with_context(|| format!("cannot read {}", f.display()))?;
        rows.extend(parse_header(&rel, &text)?);
    }
    Ok(rows)
}

/// The data of the member `name` of a `GNU` or `BSD` style `ar` archive.
fn archive_member<'a>(archive: &'a [u8], name: &str) -> Result<&'a [u8]> {
    let Some(mut rest) = archive.strip_prefix(b"!<arch>\n") else {
        bail!("not an ar archive");
    };
    let mut long_names: &[u8] = &[];
    while rest.len() >= 60 {
        let (head, tail) = rest.split_at(60);
        let field = |a: usize, b: usize| String::from_utf8_lossy(&head[a..b]).trim().to_owned();
        let size: usize = field(48, 58).parse().context("bad member size")?;
        if tail.len() < size {
            bail!("truncated archive");
        }
        let data = &tail[..size];
        let raw = field(0, 16);
        if raw == "//" {
            long_names = data;
        } else {
            let member = if let Some(idx) = raw.strip_prefix('/').filter(|i| !i.is_empty()) {
                let at: usize = idx.parse().context("bad long name index")?;
                let names = long_names.get(at..).unwrap_or_default();
                let end = names
                    .iter()
                    .position(|b| *b == b'\n')
                    .unwrap_or(names.len());
                String::from_utf8_lossy(&names[..end])
                    .trim_end_matches('/')
                    .to_owned()
            } else {
                raw.trim_end_matches('/').to_owned()
            };
            if member == name {
                return Ok(data);
            }
        }
        let skip = size + (size & 1);
        rest = tail.get(skip..).unwrap_or_default();
    }
    bail!("the archive has no member {name}")
}

/// The system subroutine names in the bytes of an object file: every run of identifier
/// characters that starts with `$` and has a name after it. Sorted, once each.
pub fn dollar_names(bytes: &[u8]) -> Vec<String> {
    let mut names: Vec<String> = bytes
        .split(|b| !(b.is_ascii_alphanumeric() || *b == b'_' || *b == b'$'))
        .filter(|run| run.len() > 1 && run[0] == b'$' && run[1] != b'$')
        .map(|run| String::from_utf8_lossy(run).into_owned())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The rows of the system subroutine names of the library archive `lib`.
pub fn system_subroutines(lib: &[u8]) -> Result<Vec<Row>> {
    let member = archive_member(lib, NAMES_MEMBER)?;
    Ok(dollar_names(member)
        .into_iter()
        .map(|value| Row {
            enum_name: NAMES_ENUM.to_owned(),
            value,
            header: NAMES_HEADER.to_owned(),
        })
        .collect())
}

/// The text of the inventory file for the slang commit `commit`.
pub fn render(commit: &str, rows: &[Row]) -> String {
    let mut out = format!("{PIN_PREFIX}{commit}\n{HEADER_LINE}");
    for r in rows {
        let _ = writeln!(out, "{}\t{}\t{}", r.enum_name, r.value, r.header);
    }
    out
}

/// The slang commit that an inventory text records.
#[cfg(test)]
pub fn recorded_commit(text: &str) -> Option<&str> {
    text.lines().next()?.strip_prefix(PIN_PREFIX)
}

/// The `rev` of the slang pin in the text of `nix/slang.nix`.
pub fn pinned_commit(slang_nix: &str) -> Option<&str> {
    let after = slang_nix.split("rev = \"").nth(1)?;
    after.split('"').next()
}

/// The `(enum, value)` pairs of an inventory text, without its comment and header lines.
#[cfg(test)]
pub fn inventory_lines(text: &str) -> Vec<(&str, &str)> {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .skip(1)
        .filter_map(|l| {
            let mut c = l.split('\t');
            Some((c.next()?, c.next()?))
        })
        .collect()
}

/// The kinds of the worker list (`enum`, `kind`, ...) that the inventory lacks, as `Enum::kind`.
/// Rows of the enums in `not_ast` are skipped; any other enum must be in the inventory. A
/// `SystemSubroutine` without a `$` (a method such as `randomize`) is in the inventory by its
/// `KnownSystemName` value, compared without case.
#[cfg(test)]
pub fn missing_worker_kinds(worker: &str, inventory: &str, not_ast: &[&str]) -> Vec<String> {
    let inv = inventory_lines(inventory);
    inventory_lines(worker)
        .into_iter()
        .filter(|(e, _)| !not_ast.contains(e))
        .filter(|row| !inv.contains(row))
        .filter(|(e, k)| {
            let method = *e == NAMES_ENUM && !k.starts_with('$');
            !(method
                && inv
                    .iter()
                    .any(|(ie, iv)| *ie == "KnownSystemName" && iv.eq_ignore_ascii_case(k)))
        })
        .map(|(e, k)| format!("{e}::{k}"))
        .collect()
}

/// The package root of the slang in the tool manifest `SC_EQUIV_TOOLS`.
fn slang_root() -> Result<PathBuf> {
    let manifest = std::env::var("SC_EQUIV_TOOLS")
        .context("SC_EQUIV_TOOLS is not set (run inside `nix develop .#synth`)")?;
    let text = fs::read_to_string(&manifest).with_context(|| format!("cannot read {manifest}"))?;
    let json: serde_json::Value = serde_json::from_str(&text)?;
    let root = json["tools"]["slang"]["root"]
        .as_str()
        .context("the manifest has no slang root")?;
    Ok(PathBuf::from(root))
}

/// Write the inventory, or with `check` compare it.
pub fn run(root: &Path, check: bool) -> Result<()> {
    let slang = slang_root()?;
    let nix =
        fs::read_to_string(root.join("nix/slang.nix")).context("cannot read nix/slang.nix")?;
    let commit = pinned_commit(&nix).context("nix/slang.nix has no rev")?;
    let mut rows = collect(&slang.join("include/slang"))?;
    let lib = fs::read(slang.join("lib/libsvlang.a")).context("cannot read lib/libsvlang.a")?;
    rows.extend(system_subroutines(&lib)?);
    let text = render(commit, &rows);
    let mut enums: Vec<&str> = rows.iter().map(|r| r.enum_name.as_str()).collect();
    enums.sort_unstable();
    enums.dedup();
    let path = root.join(OUT);
    if check {
        let have = fs::read_to_string(&path).unwrap_or_default();
        if have != text {
            bail!(
                "{OUT} differs from the headers of the pinned slang; run `cargo xtask equiv kinds`"
            );
        }
    } else {
        fs::write(&path, &text).with_context(|| format!("cannot write {}", path.display()))?;
    }
    println!("{} enums, {} kinds ({OUT})", enums.len(), rows.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        Row, archive_member, dollar_names, parse_header, pinned_commit, recorded_commit, render,
    };

    const HEADER: &str = "\
// clang-format off
#define BLOCK(x) x(Initial) x(Final) // comment x(Hidden)
SLANG_ENUM(ProcKind, BLOCK)
#undef BLOCK

#define BLOCK(x) \\
    x(Sequential) \\
    x(JoinAll)
SLANG_ENUM_SIZED(BlockKind, uint8_t, BLOCK)
#undef BLOCK
#define OP(y) y(Add) y(xor) y(Sub)
SLANG_ENUM(Operator, OP)
// SLANG_ENUM(Commented, OP)
";

    const CLASSES: &str = "\
enum class Fwd : uint8_t;
enum class SLANG_EXPORT Flags : uint8_t {
    None = 0, // nothing
    A = 1 << 0,
    B = 1 << 1,
};
class C {
    enum class Dir { In, Out, Both };
    enum class Empty {};
};
";

    fn row(e: &str, v: &str) -> Row {
        Row {
            enum_name: e.into(),
            value: v.into(),
            header: "h/a.h".into(),
        }
    }

    #[test]
    fn reads_enums_of_a_synthetic_header() {
        let rows = parse_header("h/a.h", HEADER).unwrap();
        let want = [
            row("ProcKind", "Initial"),
            row("ProcKind", "Final"),
            row("BlockKind", "Sequential"),
            row("BlockKind", "JoinAll"),
            row("Operator", "Add"),
            row("Operator", "xor"),
            row("Operator", "Sub"),
        ];
        assert_eq!(rows, want);
        assert_eq!(
            render("abc", &rows[..2]),
            "# slang abc\nenum\tvalue\theader\nProcKind\tInitial\th/a.h\nProcKind\tFinal\th/a.h\n"
        );
    }

    #[test]
    fn reads_enum_classes_flags_and_nested_types() {
        let rows = parse_header("h/a.h", CLASSES).unwrap();
        let want = [
            row("Flags", "None"),
            row("Flags", "A"),
            row("Flags", "B"),
            row("Dir", "In"),
            row("Dir", "Out"),
            row("Dir", "Both"),
        ];
        assert_eq!(rows, want);
    }

    #[test]
    fn undefined_macro_and_bad_arguments_fail() {
        let e = parse_header("a.h", "SLANG_ENUM(K, NOPE)\n").unwrap_err();
        assert!(e.to_string().contains("NOPE"), "{e}");
        let e = parse_header("a.h", "#define M(x) x(A)\nSLANG_ENUM(K, M, X)\n").unwrap_err();
        assert!(e.to_string().contains("cannot read"), "{e}");
    }

    #[test]
    fn commit_is_recorded_and_read_back() {
        let text = render("42710c78", &[]);
        assert_eq!(recorded_commit(&text), Some("42710c78"));
        assert_eq!(recorded_commit("enum\tvalue\theader\n"), None);
        let nix = "src = fetchFromGitHub {\n  rev = \"42710c78\";\n  hash = \"x\";\n};";
        assert_eq!(pinned_commit(nix), Some("42710c78"));
        assert_eq!(pinned_commit("no pin"), None);
    }

    #[test]
    fn dollar_names_are_whole_runs() {
        let bytes = b"\0$bits\0x$y\0$async$and$array\0$\0$$x\0$low\0$bits\0";
        assert_eq!(dollar_names(bytes), ["$async$and$array", "$bits", "$low"]);
    }

    #[test]
    fn archive_members_are_found_by_short_and_long_names() {
        fn entry(name: &str, data: &[u8]) -> Vec<u8> {
            let mut e = format!(
                "{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
                0,
                0,
                0,
                100_644,
                data.len()
            )
            .into_bytes();
            e.extend_from_slice(data);
            if data.len() % 2 == 1 {
                e.push(b'\n');
            }
            e
        }
        let mut ar = b"!<arch>\n".to_vec();
        ar.extend(entry("//", b"Long.cpp.o/\n"));
        ar.extend(entry("a.o/", b"odd"));
        ar.extend(entry("/0", b"$long"));
        assert_eq!(archive_member(&ar, "a.o").unwrap(), b"odd");
        assert_eq!(archive_member(&ar, "Long.cpp.o").unwrap(), b"$long");
        assert!(archive_member(&ar, "none.o").is_err());
        assert!(archive_member(b"nope", "a.o").is_err());
    }
}
