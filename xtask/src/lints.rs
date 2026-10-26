//! Lint table check: the lint tables of the crates with an unsafe exception (sc-mmap, and
//! sc-bit for a test allocator) equal the workspace table, except for that exception.

use std::path::Path;

use anyhow::{Context, Result, bail};
use toml::{Table, Value};

/// Lints that these crates set on top of the workspace table, because they hold audited
/// `unsafe` blocks. All must be `deny`.
const EXTRA: [(&str, &str); 3] = [
    ("rust", "unsafe_op_in_unsafe_fn"),
    ("clippy", "undocumented_unsafe_blocks"),
    ("clippy", "multiple_unsafe_ops_per_block"),
];

/// The crates with the unsafe exception.
const CRATES: [&str; 2] = ["sc-mmap", "sc-bit"];

pub fn check(root: &Path) -> Result<()> {
    let workspace = read(&root.join("Cargo.toml"))?;
    let workspace_lints = workspace
        .get("workspace")
        .and_then(|w| w.get("lints"))
        .and_then(Value::as_table)
        .context("Cargo.toml has no [workspace.lints]")?;
    let mut total = 0;
    for name in CRATES {
        let krate = read(&root.join(format!("crates/{name}/Cargo.toml")))?;
        let krate_lints = krate
            .get("lints")
            .and_then(Value::as_table)
            .with_context(|| format!("crates/{name}/Cargo.toml has no [lints] table"))?;
        let drift = drift(name, workspace_lints, krate_lints);
        for d in &drift {
            eprintln!("lints: {d}");
        }
        total += drift.len();
    }
    if total > 0 {
        bail!("{total} lint table difference(s)");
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
fn drift(name_of_crate: &str, workspace: &Table, krate: &Table) -> Vec<String> {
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
                None => out.push(format!("{group}.{name} is missing in {name_of_crate}")),
                Some(got) if got != want => {
                    out.push(format!(
                        "{group}.{name} is {got} in {name_of_crate}, want {want}"
                    ));
                }
                Some(_) => {}
            }
        }
        for name in kr.keys() {
            if !ws.contains_key(name) && !EXTRA.contains(&(group, name.as_str())) {
                out.push(format!("{group}.{name} is only in {name_of_crate}"));
            }
        }
        for (_, name) in EXTRA.iter().filter(|(g, _)| *g == group) {
            if kr.get(*name) != Some(&deny) {
                out.push(format!(
                    "{group}.{name} must be \"deny\" in {name_of_crate}"
                ));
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
        let d = drift("sc-mmap", &parse(WS), &parse(GOOD));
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
        let d = drift("sc-mmap", &parse(WS), &parse(bad));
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
        let d = drift("sc-mmap", &parse(WS), &parse(&missing));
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
