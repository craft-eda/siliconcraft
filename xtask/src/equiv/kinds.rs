//! `cargo xtask equiv kinds`: the inventory of every AST kind of the pinned slang.
//!
//! The kinds are the values of every `SLANG_ENUM(<Enum>, <MACRO>)` (and `SLANG_ENUM_SIZED`) in
//! the headers under `include/slang/ast/` of the slang store path. The file has one row per
//! value: `enum`, `value`, `header` (relative to `include/slang/ast/`), after a header line.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

/// The inventory file, relative to the workspace root.
const OUT: &str = "crates/sc-equiv-rtl/data/slang-kinds.tsv";
/// The header line of the file.
const HEADER_LINE: &str = "enum\tvalue\theader\n";

/// One value of one enum.
#[derive(Debug, PartialEq, Eq)]
pub struct Row {
    pub enum_name: String,
    pub value: String,
    pub header: String,
}

/// The values `x(Name)` of a macro body, where `x` is the macro parameter.
fn macro_values(param: &str, body: &str) -> Vec<String> {
    let needle = format!("{param}(");
    let mut out = Vec::new();
    let mut rest = body;
    let mut prev: Option<char> = None;
    while let Some(at) = rest.find(&needle) {
        let before = rest[..at].chars().next_back().or(prev);
        let after = &rest[at + needle.len()..];
        let Some(end) = after.find(')') else { break };
        if !before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
            let name = after[..end].trim();
            if !name.is_empty() {
                out.push(name.to_owned());
            }
        }
        prev = Some(')');
        rest = &after[end..];
    }
    out
}

/// The text of a line without its `//` comment.
fn code(line: &str) -> &str {
    line.find("//").map_or(line, |at| &line[..at])
}

/// The enums of one header, in order. `header` is the path to record.
pub fn parse_header(header: &str, text: &str) -> Result<Vec<Row>> {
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

/// The rows of every header under `ast_dir`, in path order.
pub fn collect(ast_dir: &Path) -> Result<Vec<Row>> {
    let mut files = Vec::new();
    headers(ast_dir, &mut files)?;
    let mut rows = Vec::new();
    for f in files {
        let rel = f
            .strip_prefix(ast_dir)
            .with_context(|| format!("{} is not under {}", f.display(), ast_dir.display()))?
            .to_string_lossy()
            .into_owned();
        let text =
            fs::read_to_string(&f).with_context(|| format!("cannot read {}", f.display()))?;
        rows.extend(parse_header(&rel, &text)?);
    }
    Ok(rows)
}

/// The text of the inventory file.
pub fn render(rows: &[Row]) -> String {
    let mut out = String::from(HEADER_LINE);
    for r in rows {
        let _ = writeln!(out, "{}\t{}\t{}", r.enum_name, r.value, r.header);
    }
    out
}

/// The `(enum, value)` pairs of an inventory text, without its header line.
#[cfg(test)]
pub fn inventory_lines(text: &str) -> Vec<(&str, &str)> {
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let mut c = l.split('\t');
            Some((c.next()?, c.next()?))
        })
        .collect()
}

/// The kinds of the worker list (`enum`, `kind`, ...) that the inventory lacks, as `Enum::kind`.
/// Rows of the enums in `not_ast` are no slang AST enums and are skipped; any other enum must
/// be in the inventory.
#[cfg(test)]
pub fn missing_worker_kinds(worker: &str, inventory: &str, not_ast: &[&str]) -> Vec<String> {
    let inv = inventory_lines(inventory);
    inventory_lines(worker)
        .into_iter()
        .filter(|(e, _)| !not_ast.contains(e))
        .filter(|row| !inv.contains(row))
        .map(|(e, k)| format!("{e}::{k}"))
        .collect()
}

/// The slang store path from the tool manifest `SC_EQUIV_TOOLS`.
fn slang_root() -> Result<PathBuf> {
    let manifest = std::env::var("SC_EQUIV_TOOLS")
        .context("SC_EQUIV_TOOLS is not set (run inside `nix develop .#synth`)")?;
    let text = fs::read_to_string(&manifest).with_context(|| format!("cannot read {manifest}"))?;
    let json: serde_json::Value = serde_json::from_str(&text)?;
    let bin = json["tools"]["slang"]["path"]
        .as_str()
        .context("the manifest has no slang path")?;
    Path::new(bin)
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .context("the slang path has no store root")
}

/// Write the inventory, or with `check` compare it.
pub fn run(root: &Path, check: bool) -> Result<()> {
    let ast = slang_root()?.join("include/slang/ast");
    let rows = collect(&ast)?;
    let text = render(&rows);
    let mut enums: Vec<&str> = rows.iter().map(|r| r.enum_name.as_str()).collect();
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
    use super::{Row, parse_header, render};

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
            render(&rows[..2]),
            "enum\tvalue\theader\nProcKind\tInitial\th/a.h\nProcKind\tFinal\th/a.h\n"
        );
    }

    #[test]
    fn undefined_macro_and_bad_arguments_fail() {
        let e = parse_header("a.h", "SLANG_ENUM(K, NOPE)\n").unwrap_err();
        assert!(e.to_string().contains("NOPE"), "{e}");
        let e = parse_header("a.h", "#define M(x) x(A)\nSLANG_ENUM(K, M, X)\n").unwrap_err();
        assert!(e.to_string().contains("cannot read"), "{e}");
    }
}
