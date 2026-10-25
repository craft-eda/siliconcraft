//! GitHub label sync from `.github/labels.tsv`.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::cmd;

#[derive(Debug, PartialEq)]
pub struct Label {
    pub name: String,
    pub color: String,
    pub description: String,
}

#[derive(Deserialize)]
struct Existing {
    name: String,
}

pub fn sync(root: &Path, prune: bool) -> Result<()> {
    let path = root.join(".github/labels.tsv");
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let wanted = parse(&text)?;
    for l in &wanted {
        cmd::run(
            "gh",
            &[
                "label",
                "create",
                &l.name,
                "--color",
                &l.color,
                "--description",
                &l.description,
                "--force",
            ],
        )?;
    }
    if prune {
        let json = cmd::output(
            "gh",
            &["label", "list", "--limit", "1000", "--json", "name"],
        )?;
        let existing: Vec<Existing> = serde_json::from_str(&json)?;
        for e in existing {
            if !wanted.iter().any(|w| w.name == e.name) {
                cmd::run("gh", &["label", "delete", &e.name, "--yes"])?;
            }
        }
    }
    Ok(())
}

pub fn parse(text: &str) -> Result<Vec<Label>> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        let [name, color, description] = fields[..] else {
            bail!("labels.tsv:{}: expected 3 tab-separated fields", i + 1);
        };
        if color.len() != 6 || !color.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("labels.tsv:{}: invalid colour `{color}`", i + 1);
        }
        if name.contains('`') || name.contains('|') {
            bail!(
                "labels.tsv:{}: label name `{name}` has a backtick or `|`",
                i + 1
            );
        }
        out.push(Label {
            name: name.to_owned(),
            color: color.to_owned(),
            description: description.to_owned(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rows_and_skips_comments() {
        let labels = parse("# header\nA-db\tf7e101\tArea: db\n\n").unwrap_or_default();
        assert_eq!(
            labels,
            vec![Label {
                name: "A-db".into(),
                color: "f7e101".into(),
                description: "Area: db".into()
            }]
        );
    }

    #[test]
    fn rejects_bad_rows() {
        assert!(parse("A-db\tf7e101\n").is_err());
        assert!(parse("A-db\tnothex\tx\n").is_err());
        assert!(parse("A`db\tf7e101\tx\n").is_err());
        assert!(parse("A|db\tf7e101\tx\n").is_err());
    }
}
