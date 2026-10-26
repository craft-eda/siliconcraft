//! Crate layering check: a crate depends only on lower layers.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::cmd;

#[derive(Deserialize)]
struct Table {
    #[serde(default)]
    layers: BTreeMap<String, u8>,
    #[serde(default, rename = "same-layer")]
    same_layer: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_members: Vec<String>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
}

pub fn check(root: &Path) -> Result<()> {
    let path = root.join("xtask/layers.toml");
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let table: Table = toml::from_str(&text).context("invalid xtask/layers.toml")?;
    let json = cmd::output(
        "cargo",
        &["metadata", "--format-version", "1", "--no-deps", "--locked"],
    )?;
    let meta: Metadata = serde_json::from_str(&json).context("invalid cargo metadata")?;
    let violations = violations(&table, &meta);
    for v in &violations {
        eprintln!("layering: {v}");
    }
    if !violations.is_empty() {
        bail!("{} layering violation(s)", violations.len());
    }
    eprintln!("layering: ok");
    Ok(())
}

fn violations(table: &Table, meta: &Metadata) -> Vec<String> {
    let mut out = Vec::new();
    for (krate, deps) in &table.same_layer {
        for name in std::iter::once(krate).chain(deps) {
            if !table.layers.contains_key(name) {
                out.push(format!("{name} in [same-layer] has no layer"));
            }
        }
    }
    for pkg in &meta.packages {
        if !meta.workspace_members.contains(&pkg.id) {
            continue;
        }
        let Some(&layer) = table.layers.get(&pkg.name) else {
            if pkg.name.starts_with("sc-") {
                out.push(format!("{} has no layer in xtask/layers.toml", pkg.name));
            }
            continue;
        };
        for dep in &pkg.dependencies {
            // A crate may name itself as a dev-dependency to turn on its own features in its
            // integration tests.
            if dep.name == pkg.name {
                continue;
            }
            let Some(&dep_layer) = table.layers.get(&dep.name) else {
                continue;
            };
            let allowed_same = table
                .same_layer
                .get(&pkg.name)
                .is_some_and(|deps| deps.contains(&dep.name));
            if dep_layer > layer || (dep_layer == layer && !allowed_same) {
                out.push(format!(
                    "{} (L{layer}) depends on {} (L{dep_layer})",
                    pkg.name, dep.name
                ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(pkgs: &[(&str, &[&str])]) -> Metadata {
        Metadata {
            packages: pkgs
                .iter()
                .map(|(name, deps)| Package {
                    id: (*name).to_owned(),
                    name: (*name).to_owned(),
                    dependencies: deps
                        .iter()
                        .map(|d| Dependency {
                            name: (*d).to_owned(),
                        })
                        .collect(),
                })
                .collect(),
            workspace_members: pkgs.iter().map(|(n, _)| (*n).to_owned()).collect(),
        }
    }

    fn table(src: &str) -> Table {
        toml::from_str(src).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn upward_dependency_is_a_violation() {
        let t = table("[layers]\nsc-core = 0\nsc-db = 1\n");
        let m = meta(&[("sc-core", &["sc-db"]), ("sc-db", &[])]);
        assert_eq!(violations(&t, &m).len(), 1);
    }

    #[test]
    fn same_layer_needs_an_entry() {
        let t = table("[layers]\nsc-io = 2\nsc-kernel = 2\n");
        let m = meta(&[("sc-io", &["sc-kernel"]), ("sc-kernel", &[])]);
        assert_eq!(violations(&t, &m).len(), 1);
        let t =
            table("[layers]\nsc-io = 2\nsc-kernel = 2\n[same-layer]\nsc-io = [\"sc-kernel\"]\n");
        assert_eq!(violations(&t, &m), Vec::<String>::new());
    }

    #[test]
    fn self_dev_dependency_is_not_a_violation() {
        let t = table("[layers]\nsc-io = 2\n");
        let m = meta(&[("sc-io", &["sc-io"])]);
        assert_eq!(violations(&t, &m), Vec::<String>::new());
    }

    #[test]
    fn same_layer_names_must_have_a_layer() {
        let t = table("[layers]\nsc-io = 2\n[same-layer]\nsc-io = [\"sc-kernl\"]\n");
        assert_eq!(violations(&t, &meta(&[])).len(), 1);
    }

    #[test]
    fn unlisted_platform_crate_is_a_violation() {
        let t = table("");
        let m = meta(&[("sc-core", &[]), ("xtask", &[])]);
        assert_eq!(violations(&t, &m).len(), 1);
    }
}
