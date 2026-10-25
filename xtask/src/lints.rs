//! Lint table check: the sc-mmap lint table equals the workspace table, except for the
//! unsafe exception.

use std::path::Path;

use anyhow::{Context, Result, bail};
use toml::{Table, Value};

/// Lints that sc-mmap sets on top of the workspace table, because it holds the one
/// audited `unsafe` block. All must be `deny`.
const EXTRA: [(&str, &str); 3] = [
    ("rust", "unsafe_op_in_unsafe_fn"),
    ("clippy", "undocumented_unsafe_blocks"),
    ("clippy", "multiple_unsafe_ops_per_block"),
];

pub fn check(root: &Path) -> Result<()> {
    let workspace = read(&root.join("Cargo.toml"))?;
    let krate = read(&root.join("crates/sc-mmap/Cargo.toml"))?;
    let workspace_lints = workspace
        .get("workspace")
        .and_then(|w| w.get("lints"))
        .and_then(Value::as_table)
        .context("Cargo.toml has no [workspace.lints]")?;
    let krate_lints = krate
        .get("lints")
        .and_then(Value::as_table)
        .context("crates/sc-mmap/Cargo.toml has no [lints] table")?;
    let drift = drift(workspace_lints, krate_lints);
    for d in &drift {
        eprintln!("lints: {d}");
    }
    if !drift.is_empty() {
        bail!("{} lint table difference(s) in sc-mmap", drift.len());
    }
    eprintln!("lints: ok");
    Ok(())
}

fn read(path: &Path) -> Result<Table> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    text.parse()
        .with_context(|| format!("invalid {}", path.display()))
}

/// Lists every difference between the two lint tables.
fn drift(workspace: &Table, krate: &Table) -> Vec<String> {
    let mut out = Vec::new();
    let empty = Table::new();
    let deny = Value::String("deny".into());
    for group in ["rust", "clippy"] {
        let ws = workspace
            .get(group)
            .and_then(Value::as_table)
            .unwrap_or(&empty);
        let kr = krate.get(group).and_then(Value::as_table).unwrap_or(&empty);
        for (name, want) in ws {
            let want = if (group, name.as_str()) == ("rust", "unsafe_code") {
                &deny
            } else {
                want
            };
            match kr.get(name) {
                None => out.push(format!("{group}.{name} is missing in sc-mmap")),
                Some(got) if got != want => {
                    out.push(format!("{group}.{name} is {got} in sc-mmap, want {want}"));
                }
                Some(_) => {}
            }
        }
        for name in kr.keys() {
            if !ws.contains_key(name) && !EXTRA.contains(&(group, name.as_str())) {
                out.push(format!("{group}.{name} is only in sc-mmap"));
            }
        }
        for (_, name) in EXTRA.iter().filter(|(g, _)| *g == group) {
            if kr.get(*name) != Some(&deny) {
                out.push(format!("{group}.{name} must be \"deny\" in sc-mmap"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Table {
        s.parse().unwrap()
    }

    const WS: &str = r#"
        [rust]
        unsafe_code = "forbid"
        unused = { level = "deny", priority = -1 }
        [clippy]
        unwrap_used = "deny"
    "#;
    const GOOD: &str = r#"
        [rust]
        unsafe_code = "deny"
        unsafe_op_in_unsafe_fn = "deny"
        unused = { level = "deny", priority = -1 }
        [clippy]
        unwrap_used = "deny"
        undocumented_unsafe_blocks = "deny"
        multiple_unsafe_ops_per_block = "deny"
    "#;

    #[test]
    fn matching_tables_have_no_drift() {
        let d = drift(&parse(WS), &parse(GOOD));
        assert_eq!(d, Vec::<String>::new());
    }

    #[test]
    fn missing_changed_and_extra_lints_are_reported() {
        let bad = r#"
            [rust]
            unsafe_code = "forbid"
            unsafe_op_in_unsafe_fn = "deny"
            unused = { level = "warn", priority = -1 }
            [clippy]
            todo = "deny"
            undocumented_unsafe_blocks = "deny"
            multiple_unsafe_ops_per_block = "deny"
        "#;
        let d = drift(&parse(WS), &parse(bad));
        assert_eq!(
            d,
            [
                r#"rust.unsafe_code is "forbid" in sc-mmap, want "deny""#,
                r#"rust.unused is { level = "warn", priority = -1 } in sc-mmap, want { level = "deny", priority = -1 }"#,
                "clippy.unwrap_used is missing in sc-mmap",
                "clippy.todo is only in sc-mmap",
            ]
        );
    }

    #[test]
    fn unsafe_lints_are_required_and_must_deny() {
        let missing = GOOD
            .replace("unsafe_op_in_unsafe_fn = \"deny\"", "")
            .replace(
                "multiple_unsafe_ops_per_block = \"deny\"",
                "multiple_unsafe_ops_per_block = \"warn\"",
            );
        let d = drift(&parse(WS), &parse(&missing));
        assert_eq!(
            d,
            [
                r#"rust.unsafe_op_in_unsafe_fn must be "deny" in sc-mmap"#,
                r#"clippy.multiple_unsafe_ops_per_block must be "deny" in sc-mmap"#,
            ]
        );
    }

    #[test]
    fn real_tables_match() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        check(&root).unwrap();
    }
}
