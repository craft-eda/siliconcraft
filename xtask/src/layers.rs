//! Crate layering check: a crate depends only on lower layers. Isolated groups (the
//! equivalence crates, listed in `[isolated.equiv]`) get more checks, default deny: the edges
//! of each group crate against its own list (and of the crates it reaches against theirs), a scan of the sources for
//! crate names, and a scan of the paths named in the partly allowed crates.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::cmd;

mod roles;
mod scan;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    #[serde(default)]
    layers: BTreeMap<String, u8>,
    #[serde(default, rename = "same-layer")]
    same_layer: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    isolated: BTreeMap<String, Isolated>,
    /// Workspace crates that have no layer, each with the reason. Every other workspace crate
    /// needs an entry in `layers`.
    #[serde(default, rename = "no-layer")]
    no_layer: BTreeMap<String, String>,
    /// Edges against the direction of the families that are still there, as `"from -> to"`, each
    /// with what removes it. An entry whose edge is gone is an error, so the list only shrinks.
    #[serde(default, rename = "family-exceptions")]
    family_exceptions: BTreeMap<String, String>,
    /// The crate with the seeded rule mutations and the feature that turns them on.
    #[serde(default)]
    mutation: Option<Mutation>,
    #[serde(default)]
    readers: Readers,
    /// The command layer and `sc-app` (see `roles.rs`).
    #[serde(default)]
    app: Option<roles::App>,
}

/// The crate with the seeded rule mutations and the feature that turns them on.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mutation {
    #[serde(rename = "crate")]
    krate: String,
    feature: String,
}

/// The crates that read or write a file format, and the crates that may use them as a normal
/// dependency. Any other workspace crate may use them as a dev-dependency only.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Readers {
    crates: Vec<String>,
    users: Vec<String>,
}

/// A group of crates that may depend on workspace crates only as its table allows. Default
/// deny: a workspace crate that no list names is forbidden.
#[derive(Deserialize)]
struct Isolated {
    /// The crates of the group, by name. Only a crate listed here is in the group.
    members: Vec<String>,
    /// A workspace crate whose name starts with one of these looks like a member: if it is in
    /// neither `members` nor `not-members`, it is an error, so a new crate with such a name
    /// cannot stay out of the group by being forgotten. A crate with another name is not
    /// caught. Not a way to join the group.
    prefixes: Vec<String>,
    /// Look-alikes that are deliberately outside the group, each with the reason. An entry
    /// must be a workspace crate, start with a prefix, not be a member and have a reason.
    #[serde(default, rename = "not-members")]
    not_members: BTreeMap<String, String>,
    /// Workspace crates that no group crate may reach, directly, through another crate or as a
    /// dev-dependency. Naming them only gives a clearer message: a crate that is not on an
    /// allow list is forbidden anyway.
    #[serde(default)]
    forbidden: Vec<String>,
    /// Every workspace crate on this layer or above is forbidden too.
    #[serde(default, rename = "forbidden-layer")]
    forbidden_layer: Option<u8>,
    /// Crates that a group crate may use as a dev-dependency, and only as one.
    #[serde(default, rename = "dev-allow")]
    dev_allow: Vec<String>,
    /// Per group crate: the workspace crates outside the group that it may depend on directly
    /// (normal, build and dev edges). The group crates it may use are the group's.
    #[serde(default)]
    allow: BTreeMap<String, Vec<String>>,
    /// Per crate outside the group that a group crate reaches: the workspace crates it may
    /// depend on (normal and build edges). The edges are judged where they are reached, so a
    /// crate that may be used through `sc-check` is not allowed for a group crate by that.
    #[serde(default)]
    shared: BTreeMap<String, Vec<String>>,
    /// Crates of the group that depend on no workspace crate but the ones listed here, which
    /// depend on none.
    #[serde(default)]
    closed: BTreeMap<String, Vec<String>>,
    /// Group crates that may have a build script or a proc-macro target.
    #[serde(default, rename = "build-allow")]
    build_allow: Vec<String>,
    /// Per group crate: the external (non-workspace) crates it may depend on, in any kind of
    /// edge. Default deny, and a listed crate that the package lacks is a message too.
    #[serde(default)]
    external: BTreeMap<String, Vec<String>>,
    /// Per crate outside the group that a group crate reaches (a `shared` key): the external
    /// (non-workspace) crates it may depend on (normal and build edges). Default deny, and a
    /// listed crate that the package lacks is a message too.
    #[serde(default, rename = "shared-external")]
    shared_external: BTreeMap<String, Vec<String>>,
    /// Per crate outside the group: the only paths of it that the sources may name.
    #[serde(default)]
    paths: BTreeMap<String, PathRule>,
}

/// The paths of one workspace crate that the sources of a group crate may name. Default deny:
/// a path that no entry of `allow` starts is refused, and an empty `allow` bans the crate.
#[derive(Deserialize)]
struct PathRule {
    /// Allowed paths after `crate::` (`text`, `verilog::read`): modules, types or functions.
    /// A path that continues one of these is allowed. A module that only leads to an allowed
    /// path (`verilog` for `verilog::read`) is not: name the path.
    #[serde(default)]
    allow: Vec<String>,
    /// The reason, printed with a hit.
    why: String,
}

impl Isolated {
    fn in_group(&self, name: &str) -> bool {
        self.members.iter().any(|m| m == name)
    }

    /// The prefix of the group that `name` starts with, member or not.
    fn look_alike_prefix(&self, name: &str) -> Option<&str> {
        self.prefixes
            .iter()
            .map(String::as_str)
            .find(|p| !p.is_empty() && name.starts_with(p))
    }

    /// The prefix of the group that `name` starts with, when the crate is neither a member nor
    /// listed in `not-members`.
    fn look_alike(&self, name: &str) -> Option<&str> {
        if self.in_group(name) || self.not_members.contains_key(name) {
            return None;
        }
        self.look_alike_prefix(name)
    }

    /// Whether no group crate may reach `name`.
    fn is_forbidden(&self, layers: &BTreeMap<String, u8>, name: &str) -> bool {
        self.forbidden.iter().any(|f| f == name)
            || self
                .forbidden_layer
                .is_some_and(|min| layers.get(name).is_some_and(|l| *l >= min))
    }

    /// The workspace crates outside the group that `krate` names in its sources and manifest.
    fn nameable(&self, krate: &str) -> Vec<&str> {
        if let Some(allowed) = self.closed.get(krate) {
            return allowed.iter().map(String::as_str).collect();
        }
        self.allow
            .get(krate)
            .into_iter()
            .flatten()
            .chain(&self.dev_allow)
            .map(String::as_str)
            .collect()
    }
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_members: Vec<String>,
}

#[derive(Deserialize, Default)]
struct Package {
    id: String,
    name: String,
    dependencies: Vec<Dependency>,
    /// The path of the manifest; the directory of the package is its parent.
    #[serde(default)]
    manifest_path: String,
    #[serde(default)]
    targets: Vec<Target>,
    /// The feature table: a feature name and what it turns on.
    #[serde(default)]
    features: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize, Default)]
struct Target {
    name: String,
    #[serde(default)]
    kind: Vec<String>,
    #[serde(default)]
    src_path: String,
}

#[derive(Deserialize, Default)]
struct Dependency {
    name: String,
    /// `None` for a normal dependency, else `"dev"` or `"build"`.
    #[serde(default)]
    kind: Option<String>,
    /// The name the dependency has in the source, when it is not the package name; this
    /// includes a rename inherited from `[workspace.dependencies]`.
    #[serde(default)]
    rename: Option<String>,
    /// `None` for a path dependency, else the registry or the repository.
    #[serde(default)]
    source: Option<String>,
    /// The directory of a path dependency.
    #[serde(default)]
    path: Option<String>,
    /// The features the dependency edge turns on.
    #[serde(default)]
    features: Vec<String>,
}

pub fn check(root: &Path) -> Result<()> {
    let path = root.join("xtask/layers.toml");
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let table: Table = toml::from_str(&text).context("invalid xtask/layers.toml")?;
    if table.readers.crates.is_empty() {
        bail!("xtask/layers.toml has no [readers] table or its `crates` list is empty");
    }
    let json = cmd::output(
        "cargo",
        &["metadata", "--format-version", "1", "--no-deps", "--locked"],
    )?;
    let meta: Metadata = serde_json::from_str(&json).context("invalid cargo metadata")?;
    let mut violations = violations(&table, &meta);
    violations.extend(family_violations(&table, &meta));
    violations.extend(isolated_violations(&table, &meta));
    violations.extend(reader_violations(&table, &meta));
    violations.extend(external_violations(&table, &meta));
    violations.extend(shared_external_violations(&table, &meta));
    violations.extend(library_names(&meta));
    violations.extend(mutation_config_violations(&table, &meta));
    if let Some(m) = &table.mutation {
        violations.extend(mutation_violations(m, &meta));
    }
    violations.extend(scan_packages(root, &table, &meta));
    violations.extend(roles::violations(root, &table, &meta));
    for v in &violations {
        eprintln!("layering: {v}");
    }
    if !violations.is_empty() {
        bail!("{} layering violation(s)", violations.len());
    }
    eprintln!("layering: ok");
    Ok(())
}

pub(crate) fn is_test_attrs(attrs: &[syn::Attribute]) -> bool {
    roles::is_test(attrs)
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
    for (name, reason) in &table.no_layer {
        let exists = meta
            .packages
            .iter()
            .any(|p| &p.name == name && meta.workspace_members.contains(&p.id));
        if !exists {
            out.push(format!(
                "{name} in [no-layer] is not a workspace crate; change xtask/layers.toml"
            ));
        }
        if table.layers.contains_key(name) {
            out.push(format!(
                "{name} is in [no-layer] and also has a layer; change xtask/layers.toml"
            ));
        }
        if reason.trim().is_empty() {
            out.push(format!(
                "{name} in [no-layer] has an empty reason; change xtask/layers.toml"
            ));
        }
    }
    for pkg in &meta.packages {
        if !meta.workspace_members.contains(&pkg.id) {
            continue;
        }
        let Some(&layer) = table.layers.get(&pkg.name) else {
            if !table.no_layer.contains_key(&pkg.name) {
                out.push(format!(
                    "{} has no layer in xtask/layers.toml; give it one in [layers], or name it \
                     with a reason in [no-layer]",
                    pkg.name
                ));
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

/// What a crate is for, from the start of its name: `craft-` is shared, `sc-` is implementation
/// and `fc-` is verification. A crate with another name (a program, the tooling) has no family.
fn family(name: &str) -> Option<&'static str> {
    ["craft", "sc", "fc"].into_iter().find(|f| {
        name.strip_prefix(f)
            .is_some_and(|rest| rest.starts_with('-'))
    })
}

/// The direction of the families: a shared crate uses shared crates only, and implementation and
/// verification never use each other. Every kind of edge counts, dev and build edges too. A crate
/// without a family may use all of them, and a crate with one may not use it.
fn family_violations(table: &Table, meta: &Metadata) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let members: std::collections::BTreeSet<&str> = meta
        .packages
        .iter()
        .filter(|p| meta.workspace_members.contains(&p.id))
        .map(|p| p.name.as_str())
        .collect();
    for pkg in &meta.packages {
        let Some(from) = family(&pkg.name).filter(|_| members.contains(pkg.name.as_str())) else {
            continue;
        };
        for dep in &pkg.dependencies {
            let name = dep.name.as_str();
            if !members.contains(name) {
                continue;
            }
            let to = family(name);
            if to == Some("craft") || to == Some(from) {
                continue;
            }
            let edge = format!("{} -> {name}", pkg.name);
            if !seen.insert(edge.clone()) || table.family_exceptions.contains_key(&edge) {
                continue;
            }
            out.push(format!(
                "{edge} is against the direction of the families: craft-* uses craft-* only, sc-* \
                 and fc-* never use each other, and no crate of a family uses a program; move what \
                 both need to a craft-* crate"
            ));
        }
    }
    for (edge, reason) in &table.family_exceptions {
        if !seen.contains(edge) {
            out.push(format!(
                "{edge} in [family-exceptions] is no edge against the direction any more; take it \
                 out of xtask/layers.toml"
            ));
        }
        if reason.trim().is_empty() {
            out.push(format!(
                "{edge} in [family-exceptions] does not say what removes it; change xtask/layers.toml"
            ));
        }
    }
    out
}

/// The reader-edge rule: a normal or build edge to a reader crate (`[readers] crates`) is allowed
/// only from a reader crate or a crate named in `[readers] users`.
fn reader_violations(table: &Table, meta: &Metadata) -> Vec<String> {
    let readers = &table.readers;
    let mut out = Vec::new();
    for pkg in &meta.packages {
        if !meta.workspace_members.contains(&pkg.id)
            || readers.crates.contains(&pkg.name)
            || readers.users.contains(&pkg.name)
        {
            continue;
        }
        for dep in &pkg.dependencies {
            if dep.kind.as_deref() != Some("dev") && readers.crates.contains(&dep.name) {
                out.push(format!(
                    "{} depends on the reader {}; use it as a dev-dependency or add {} to [readers] users",
                    pkg.name, dep.name, pkg.name
                ));
            }
        }
    }
    out
}

/// The dependency check of every isolated group.
fn isolated_violations(table: &Table, meta: &Metadata) -> Vec<String> {
    let members: BTreeMap<&str, &Package> = meta
        .packages
        .iter()
        .filter(|p| meta.workspace_members.contains(&p.id))
        .map(|p| (p.name.as_str(), p))
        .collect();
    let mut out = Vec::new();
    for (group, iso) in &table.isolated {
        out.extend(config_violations(group, iso, &members));
        out.extend(dependency_violations(group, iso, &members));
        for (name, pkg) in &members {
            if iso.in_group(name) {
                closure(group, iso, &table.layers, &members, pkg, &mut out);
            }
        }
    }
    out
}

/// The empty lists of a group and the names of its table that are no workspace crate (one
/// message for a crate, whatever number of tables name it).
fn named_violations(
    group: &str,
    iso: &Isolated,
    members: &BTreeMap<&str, &Package>,
) -> Vec<String> {
    let mut out = Vec::new();
    if iso.members.is_empty() {
        out.push(format!(
            "[isolated.{group}] has an empty `members` list; change xtask/layers.toml"
        ));
    }
    if iso.prefixes.is_empty() {
        out.push(format!(
            "[isolated.{group}] has an empty `prefixes` list, so no crate can look like a \
             member; change xtask/layers.toml"
        ));
    }
    if iso.prefixes.iter().any(String::is_empty) {
        out.push(format!(
            "[isolated.{group}] has an empty entry in `prefixes`; change xtask/layers.toml"
        ));
    }
    // Every name the table gives, with the tables that name it. A name that is no workspace
    // crate gets one message, whatever number of tables name it.
    let mut named: BTreeMap<String, Vec<&'static str>> = BTreeMap::new();
    let mut add = |name: &String, table: &'static str| {
        let tables = named.entry(name.clone()).or_default();
        if !tables.contains(&table) {
            tables.push(table);
        }
    };
    for n in &iso.members {
        add(n, "`members`");
    }
    for n in &iso.forbidden {
        add(n, "`forbidden`");
    }
    for n in &iso.dev_allow {
        add(n, "`dev-allow`");
    }
    for n in iso.closed.keys().chain(iso.closed.values().flatten()) {
        add(n, "`closed`");
    }
    for n in iso.allow.keys().chain(iso.allow.values().flatten()) {
        add(n, "`allow`");
    }
    for n in iso.shared.keys().chain(iso.shared.values().flatten()) {
        add(n, "`shared`");
    }
    for n in iso.paths.keys() {
        add(n, "`paths`");
    }
    for n in iso.external.keys() {
        add(n, "`external`");
    }
    for n in &iso.build_allow {
        add(n, "`build-allow`");
    }
    for n in iso.not_members.keys() {
        add(n, "`not-members`");
    }
    for (name, tables) in &named {
        if !members.contains_key(name.as_str()) {
            out.push(format!(
                "{name} in [isolated.{group}] is not a workspace crate (named in {}); change \
                 xtask/layers.toml",
                tables.join(", ")
            ));
        }
    }
    out
}

/// The mistakes of the membership of a group: empty lists, a name that is no workspace crate,
/// a group table that names a crate outside `members`, a bad `not-members` entry and a
/// look-alike that is listed nowhere.
fn membership_violations(
    group: &str,
    iso: &Isolated,
    members: &BTreeMap<&str, &Package>,
) -> Vec<String> {
    let mut out = Vec::new();
    out.extend(named_violations(group, iso, members));
    // A group table that names a workspace crate outside `members`.
    let group_keys = iso
        .external
        .keys()
        .map(|k| (k, "external"))
        .chain(iso.build_allow.iter().map(|k| (k, "build-allow")))
        .chain(iso.allow.keys().map(|k| (k, "allow")))
        .chain(iso.closed.keys().map(|k| (k, "closed")));
    let mut stray: BTreeSet<&str> = BTreeSet::new();
    for (krate, table) in group_keys {
        if !iso.in_group(krate) && members.contains_key(krate.as_str()) {
            stray.insert(krate);
            out.push(format!(
                "{krate} is named in [isolated.{group}] `{table}` but is not in its `members`; \
                 list it in `members` or remove the entry in xtask/layers.toml"
            ));
        }
    }
    for (name, entry) in &iso.not_members {
        let why = if iso.in_group(name) {
            Some("is in `members`")
        } else if iso.look_alike_prefix(name).is_none() {
            Some("starts with none of `prefixes`")
        } else if entry.trim().is_empty() {
            Some("has an empty reason")
        } else {
            None
        };
        if let Some(why) = why.filter(|_| members.contains_key(name.as_str())) {
            out.push(format!(
                "{name} in [isolated.{group}] `not-members` {why}; change xtask/layers.toml"
            ));
        }
    }
    for name in members.keys() {
        if stray.contains(name) {
            continue;
        }
        if let Some(prefix) = iso.look_alike(name) {
            out.push(format!(
                "{name} starts with `{prefix}`, a prefix of [isolated.{group}], but is in \
                 neither `members` nor `not-members`; in xtask/layers.toml list it in \
                 `members` (with an allow list, or in `closed`), or in `not-members` with the \
                 reason it is outside the group, or rename it"
            ));
        }
    }
    out
}

/// The mistakes of the table of a group: a name that is no workspace crate, and a crate that
/// is forbidden and allowed at once.
fn config_violations(
    group: &str,
    iso: &Isolated,
    members: &BTreeMap<&str, &Package>,
) -> Vec<String> {
    let mut out = Vec::new();
    out.extend(membership_violations(group, iso, members));
    for (krate, rule) in &iso.paths {
        for entry in &rule.allow {
            let bad = entry.is_empty()
                || entry
                    .split("::")
                    .any(|seg| seg.is_empty() || !seg.bytes().all(is_name_byte));
            if bad {
                out.push(format!(
                    "`{entry}` in [isolated.{group}.paths.{krate}] is not a path"
                ));
            }
        }
    }
    let lists = iso.allow.iter().chain(&iso.shared);
    for (owner, list) in lists {
        for name in list {
            if iso.forbidden.contains(name) {
                out.push(format!(
                    "{name} is forbidden in [isolated.{group}] and also listed for {owner}"
                ));
            }
        }
    }
    for name in &iso.dev_allow {
        if iso.forbidden.contains(name) {
            out.push(format!(
                "{name} is forbidden in [isolated.{group}] and also in dev-allow"
            ));
        }
    }
    out
}

/// The message for a package that has the name of a workspace crate but is no member (from a
/// remote source or a registry). The walk does not follow it, so it must not pass unseen.
fn non_member(group: &str, root: &str, name: &str, chain: &[&str]) -> String {
    format!(
        "[isolated.{group}] {root} reaches {name}, which has the name of a workspace crate but \
         is not a workspace member: {} -> {name}",
        chain.join(" -> ")
    )
}

/// Walks the dependencies of `root`, a crate of the group. Its own normal, build and dev edges
/// must be on its allow list (or reach a crate of the group, or a dev-allow crate by a dev
/// edge); the normal and build edges of every other crate that it reaches must be on the
/// `shared` list of that crate. A crate of the group is not entered: its own closure is
/// checked with its own list. Only workspace crates are followed.
fn closure(
    group: &str,
    iso: &Isolated,
    layers: &BTreeMap<String, u8>,
    members: &BTreeMap<&str, &Package>,
    root: &Package,
    out: &mut Vec<String>,
) {
    let closed = iso.closed.get(&root.name);
    if closed.is_none() && !iso.allow.contains_key(&root.name) {
        out.push(format!(
            "[isolated.{group}] {} has no allow list: a crate that no list names may use no \
             workspace crate",
            root.name
        ));
        return;
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    seen.insert(root.name.as_str());
    // A crate and the chain from the root to it.
    let mut queue: VecDeque<(&Package, Vec<&str>)> = VecDeque::new();
    queue.push_back((root, vec![root.name.as_str()]));
    while let Some((pkg, chain)) = queue.pop_front() {
        let is_root = std::ptr::eq(pkg, root);
        for dep in &pkg.dependencies {
            let dev = dep.kind.as_deref() == Some("dev");
            if !is_root && dev {
                continue;
            }
            let Some(next) = members.get(dep.name.as_str()) else {
                if layers.contains_key(&dep.name) && dep.name != root.name {
                    out.push(non_member(group, &root.name, &dep.name, &chain));
                }
                continue;
            };
            if next.name == root.name {
                continue;
            }
            let kind = dep
                .kind
                .as_deref()
                .map_or_else(String::new, |k| format!(" ({k})"));
            let path = format!("{} -> {}{kind}", chain.join(" -> "), next.name);
            let in_group = iso.in_group(&next.name);
            let message = if let Some(allowed) = closed {
                (!is_root || !allowed.contains(&next.name)).then(|| {
                    format!(
                        "[isolated.{group}] {} is closed but reaches workspace crate {}: {path}",
                        root.name, next.name
                    )
                })
            } else if iso.is_forbidden(layers, &next.name) {
                Some(format!(
                    "[isolated.{group}] {} reaches {}, which is forbidden to the group: {path}",
                    root.name, next.name
                ))
            } else if is_root {
                let listed = iso.allow[&root.name].contains(&next.name);
                let dev_only = iso.dev_allow.contains(&next.name);
                if in_group || listed || (dev_only && dev) {
                    None
                } else if dev_only {
                    Some(format!(
                        "[isolated.{group}] {} may be used as a dev-dependency only, not by {}: \
                         {path}",
                        next.name, root.name
                    ))
                } else {
                    Some(format!(
                        "[isolated.{group}] {} reaches {}, which is not on its allow list: {path}; if {} is \
                         part of the checker add it to `members` of [isolated.{group}], else \
                         add it to `allow` and `shared` in xtask/layers.toml",
                        root.name, next.name, next.name
                    ))
                }
            } else if iso.shared[&pkg.name].contains(&next.name) {
                // A crate is queued only with a `shared` list.
                None
            } else {
                Some(format!(
                    "[isolated.{group}] {} reaches {} through {}, which may not depend on \
                     it: {path}",
                    root.name, next.name, pkg.name
                ))
            };
            if let Some(message) = message {
                out.push(message);
                // What lies behind a crate that is not allowed is not reported again.
                continue;
            }
            if !in_group && seen.insert(next.name.as_str()) {
                if !iso.shared.contains_key(&next.name) {
                    // Also a crate without workspace dependencies: its external crates are
                    // judged by the `shared-external` check, which needs the key.
                    out.push(format!(
                        "[isolated.{group}] {} reaches {}, which has no `shared` list: {path}",
                        root.name, next.name
                    ));
                    continue;
                }
                let mut c = chain.clone();
                c.push(next.name.as_str());
                queue.push_back((next, c));
            }
        }
    }
}

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// The external dependencies of the group crates against `[isolated.<group>.external]`: one
/// that is not listed is a message, and so is a listed one that the crate does not have.
fn external_violations(table: &Table, meta: &Metadata) -> Vec<String> {
    let names: BTreeSet<&str> = meta
        .packages
        .iter()
        .filter(|p| meta.workspace_members.contains(&p.id))
        .map(|p| p.name.as_str())
        .collect();
    let mut out = Vec::new();
    for (group, iso) in &table.isolated {
        for pkg in meta
            .packages
            .iter()
            .filter(|p| meta.workspace_members.contains(&p.id) && iso.in_group(&p.name))
        {
            let listed: &[String] = iso.external.get(&pkg.name).map_or(&[], Vec::as_slice);
            let mut have: BTreeSet<&str> = BTreeSet::new();
            for dep in &pkg.dependencies {
                if names.contains(dep.name.as_str()) {
                    continue;
                }
                have.insert(dep.name.as_str());
                if !listed.contains(&dep.name) {
                    out.push(format!(
                        "[isolated.{group}] {} depends on the external crate {}, which is not on \
                         its [isolated.{group}.external] list",
                        pkg.name, dep.name
                    ));
                }
            }
            for name in listed {
                if !have.contains(name.as_str()) {
                    out.push(format!(
                        "[isolated.{group}.external] lists {name} for {}, which does not depend \
                         on it",
                        pkg.name
                    ));
                }
            }
        }
    }
    out
}

/// The external dependencies (normal and build edges) of every crate outside the group that a
/// group crate reaches (a `shared` key) against `[isolated.<group>.shared-external]`: one that is
/// not listed is a message, and so is a listed one that the crate does not have.
fn shared_external_violations(table: &Table, meta: &Metadata) -> Vec<String> {
    let names: BTreeSet<&str> = meta
        .packages
        .iter()
        .filter(|p| meta.workspace_members.contains(&p.id))
        .map(|p| p.name.as_str())
        .collect();
    let mut out = Vec::new();
    for (group, iso) in &table.isolated {
        for pkg in meta
            .packages
            .iter()
            .filter(|p| meta.workspace_members.contains(&p.id) && iso.shared.contains_key(&p.name))
        {
            let listed: &[String] = iso
                .shared_external
                .get(&pkg.name)
                .map_or(&[], Vec::as_slice);
            let mut have: BTreeSet<&str> = BTreeSet::new();
            for dep in &pkg.dependencies {
                if names.contains(dep.name.as_str()) || dep.kind.as_deref() == Some("dev") {
                    continue;
                }
                have.insert(dep.name.as_str());
                if !listed.contains(&dep.name) {
                    out.push(format!(
                        "[isolated.{group}] {} depends on the external crate {}, which is not on \
                         its [isolated.{group}.shared-external] list",
                        pkg.name, dep.name
                    ));
                }
            }
            for name in listed {
                if !have.contains(name.as_str()) {
                    out.push(format!(
                        "[isolated.{group}.shared-external] lists {name} for {}, which does not \
                         depend on it",
                        pkg.name
                    ));
                }
            }
        }
        for krate in iso.shared_external.keys() {
            if !iso.shared.contains_key(krate) {
                out.push(format!(
                    "{krate} in [isolated.{group}.shared-external] is not a key of \
                     [isolated.{group}.shared]"
                ));
            }
        }
    }
    out
}

/// The library target of every workspace member is named after its package (`-` as `_`): the
/// scans know a crate by that name.
fn library_names(meta: &Metadata) -> Vec<String> {
    let mut out = Vec::new();
    for pkg in meta
        .packages
        .iter()
        .filter(|p| meta.workspace_members.contains(&p.id))
    {
        for t in &pkg.targets {
            let library = ["lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"]
                .iter()
                .any(|k| t.kind.iter().any(|x| x == k));
            if library && t.name != pkg.name.replace('-', "_") {
                out.push(format!(
                    "{}: the library target is named {}, not {}; the scans know a crate by the \
                     name of its package",
                    pkg.name,
                    t.name,
                    pkg.name.replace('-', "_")
                ));
            }
        }
    }
    out
}

/// Lexically removes `.` and `..` from a path.
fn normalised(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The cargo targets of a group package: every source path inside the package directory, a
/// library named after the package (the scans know a crate by that name), and a build script
/// or a proc-macro target only for a crate on `build-allow`.
fn target_violations(iso: &Isolated, pkg: &Package, dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let root = dir.canonicalize().unwrap_or_else(|_| normalised(dir));
    for t in &pkg.targets {
        let src = Path::new(&t.src_path);
        let src = src.canonicalize().unwrap_or_else(|_| normalised(src));
        if !src.starts_with(&root) {
            out.push(format!(
                "{}: the target {} has its source {} outside the package directory",
                pkg.name, t.name, t.src_path
            ));
        }
        let is = |k: &str| t.kind.iter().any(|x| x == k);
        let library = ["lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"]
            .iter()
            .any(|k| is(k));
        if library && t.name != pkg.name.replace('-', "_") {
            out.push(format!(
                "{}: the library target is named {}, not {}; the scans know a crate by the \
                 name of its package",
                pkg.name,
                t.name,
                pkg.name.replace('-', "_")
            ));
        }
        if (is("custom-build") || is("proc-macro")) && !iso.build_allow.contains(&pkg.name) {
            out.push(format!(
                "{}: the target {} is a {}, which only a crate on `build-allow` may have",
                pkg.name,
                t.name,
                if is("proc-macro") {
                    "proc-macro"
                } else {
                    "build script"
                }
            ));
        }
    }
    out
}

/// The scan of the sources of every isolated group. The packages of a group and their
/// directories come from the manifest paths of the metadata, not from folder names.
fn scan_packages(root: &Path, table: &Table, meta: &Metadata) -> Vec<String> {
    let members: Vec<&Package> = meta
        .packages
        .iter()
        .filter(|p| meta.workspace_members.contains(&p.id))
        .collect();
    let idents: BTreeMap<String, String> = members
        .iter()
        .map(|p| (p.name.replace('-', "_"), p.name.clone()))
        .collect();
    let mut out = Vec::new();
    for iso in table.isolated.values() {
        for pkg in members.iter().filter(|p| iso.in_group(&p.name)) {
            let Some(dir) = Path::new(&pkg.manifest_path)
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
            else {
                out.push(format!("{} has no manifest directory to scan", pkg.name));
                continue;
            };
            out.extend(target_violations(iso, pkg, dir));
            let shown = dir.strip_prefix(root).unwrap_or(dir).display().to_string();
            let scope = scan::Scope::new(iso, &pkg.name, &idents).in_dir(dir, &shown);
            out.extend(scan::scan_dir(&scope, dir, &shown));
            for t in &pkg.targets {
                out.extend(scan::scan_target(
                    &scope,
                    dir,
                    &shown,
                    Path::new(&t.src_path),
                ));
            }
        }
    }
    let mut seen = BTreeSet::new();
    out.retain(|m| seen.insert(m.clone()));
    out
}

/// Whether the path dependency `path` is the directory of the workspace crate `member`.
fn is_directory_of(member: &Package, path: &str) -> bool {
    let Some(dir) = Path::new(&member.manifest_path).parent() else {
        return false;
    };
    let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    };
    same(dir, Path::new(path))
}

/// The edges of the group crates by what cargo reports for each: a rename of a workspace crate
/// (also one inherited from `[workspace.dependencies]`) hides it from the source scan, and a
/// path dependency that is not the directory of the workspace crate of that name is a shim.
fn dependency_violations(
    group: &str,
    iso: &Isolated,
    members: &BTreeMap<&str, &Package>,
) -> Vec<String> {
    let mut out = Vec::new();
    for (name, pkg) in members.iter().filter(|(n, _)| iso.in_group(n)) {
        for dep in &pkg.dependencies {
            if let Some(rename) = &dep.rename
                && members.contains_key(dep.name.as_str())
            {
                out.push(format!(
                    "[isolated.{group}] {name} renames the workspace crate {} as `{rename}`; \
                     the scans know a crate by its name only",
                    dep.name
                ));
            }
            let (None, Some(path)) = (&dep.source, &dep.path) else {
                continue;
            };
            let real = members
                .get(dep.name.as_str())
                .is_some_and(|m| m.manifest_path.is_empty() || is_directory_of(m, path));
            if !real {
                out.push(format!(
                    "[isolated.{group}] {name} depends on {} by the path {path}, which is not \
                     the workspace crate of that name",
                    dep.name
                ));
            }
        }
    }
    out
}

/// The mutation feature (`[mutation]` in `layers.toml`) of its crate may be turned on by a dev-dependency
/// edge only. Refused: a normal or build edge that names it; a feature of another crate that
/// forwards it (`dep/feature` or the weak `dep?/feature`, also through a renamed dependency);
/// and a feature of that crate itself, `default` included, that enables it directly or
/// through other features.
fn mutation_violations(m: &Mutation, meta: &Metadata) -> Vec<String> {
    let (mutation_crate, mutation_feature) = (m.krate.as_str(), m.feature.as_str());
    let mut out = Vec::new();
    for pkg in &meta.packages {
        for dep in &pkg.dependencies {
            if dep.name == mutation_crate
                && dep.kind.as_deref() != Some("dev")
                && dep.features.iter().any(|f| f == mutation_feature)
            {
                out.push(format!(
                    "{} turns on {mutation_feature} of {mutation_crate} through a {} \
                     dependency; only a dev-dependency may",
                    pkg.name,
                    dep.kind.as_deref().unwrap_or("normal"),
                ));
            }
        }
        if pkg.name == mutation_crate {
            out.extend(own_feature_violations(m, pkg));
            continue;
        }
        for (name, on) in &pkg.features {
            for item in on {
                let Some((dep, feature)) = item.split_once('/') else {
                    continue;
                };
                let dep = dep.strip_suffix('?').unwrap_or(dep);
                let reaches = pkg.dependencies.iter().any(|d| {
                    d.name == mutation_crate && d.rename.as_deref().unwrap_or(&d.name) == dep
                });
                if reaches && feature == mutation_feature {
                    out.push(format!(
                        "feature {name} of {} forwards {mutation_feature} of {mutation_crate} \
                         ({item}); only a dev-dependency may turn it on",
                        pkg.name
                    ));
                }
            }
        }
    }
    out
}

/// The features of the mutation crate that turn its mutation feature on, other than the feature
/// itself.
fn own_feature_violations(m: &Mutation, pkg: &Package) -> Vec<String> {
    let (mutation_crate, mutation_feature) = (m.krate.as_str(), m.feature.as_str());
    let mut out = Vec::new();
    for name in pkg.features.keys().filter(|n| *n != mutation_feature) {
        let mut seen = BTreeSet::new();
        let mut todo = vec![name.as_str()];
        while let Some(f) = todo.pop() {
            if !seen.insert(f) {
                continue;
            }
            if f == mutation_feature {
                out.push(format!(
                    "feature {name} of {mutation_crate} enables {mutation_feature}; only a \
                     dev-dependency may turn it on"
                ));
                break;
            }
            todo.extend(
                pkg.features
                    .get(f)
                    .into_iter()
                    .flatten()
                    .map(String::as_str),
            );
        }
    }
    out
}

/// The `[mutation]` table must be there and name a workspace crate that has the feature, so
/// the check cannot go quiet after a rename.
fn mutation_config_violations(table: &Table, meta: &Metadata) -> Vec<String> {
    let Some(m) = &table.mutation else {
        return vec!["xtask/layers.toml has no [mutation] table".to_owned()];
    };
    let pkg = meta
        .packages
        .iter()
        .find(|p| p.name == m.krate && meta.workspace_members.contains(&p.id));
    match pkg {
        None => vec![format!(
            "{} in [mutation] is not a workspace crate; change xtask/layers.toml",
            m.krate
        )],
        Some(p) if !p.features.contains_key(&m.feature) => vec![format!(
            "{} in [mutation] has no feature {}; change xtask/layers.toml",
            m.krate, m.feature
        )],
        Some(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MUTATION_CRATE: &str = "craft-model";
    const MUTATION_FEATURE: &str = "mutation-controls";

    fn mutation_table() -> Mutation {
        Mutation {
            krate: MUTATION_CRATE.to_owned(),
            feature: MUTATION_FEATURE.to_owned(),
        }
    }

    fn mutation_feature_violations(meta: &Metadata) -> Vec<String> {
        mutation_violations(&mutation_table(), meta)
    }

    /// Packages with their dependencies. A dependency written `dev:name` is a
    /// dev-dependency, `build:name` a build dependency.
    fn meta(pkgs: &[(&str, &[&str])]) -> Metadata {
        Metadata {
            packages: pkgs
                .iter()
                .map(|(name, deps)| Package {
                    id: (*name).to_owned(),
                    name: (*name).to_owned(),
                    dependencies: deps
                        .iter()
                        .map(|d| match d.split_once(':') {
                            Some((kind, name)) => Dependency {
                                name: name.to_owned(),
                                kind: Some(kind.to_owned()),
                                ..Default::default()
                            },
                            None => Dependency {
                                name: (*d).to_owned(),
                                kind: None,
                                ..Default::default()
                            },
                        })
                        .collect(),
                    ..Default::default()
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
        let t = table("[layers]\ncraft-core = 0\ncraft-db = 1\n");
        let m = meta(&[("craft-core", &["craft-db"]), ("craft-db", &[])]);
        assert_eq!(violations(&t, &m).len(), 1);
    }

    #[test]
    fn families_keep_their_direction() {
        let t = table("");
        let m = meta(&[
            ("craft-db", &["sc-rckit"]),
            ("craft-logic", &["dev:fc-cert"]),
            ("sc-app", &["fc-equiv", "craft-db"]),
            ("fc-equiv", &["build:sc-io", "craft-db"]),
            ("sc-io", &["siliconcraft", "sc-rckit"]),
            ("siliconcraft", &["sc-app", "fc-equiv"]),
            ("sc-rckit", &[]),
            ("fc-cert", &[]),
        ]);
        let edges: Vec<String> = family_violations(&t, &m)
            .iter()
            .map(|v| v.split(" is ").next().unwrap_or_default().to_owned())
            .collect();
        assert_eq!(
            edges,
            [
                "craft-db -> sc-rckit",
                "craft-logic -> fc-cert",
                "sc-app -> fc-equiv",
                "fc-equiv -> sc-io",
                "sc-io -> siliconcraft",
            ]
        );
    }

    #[test]
    fn family_exceptions_only_shrink() {
        let m = meta(&[("craft-db", &["sc-rckit"]), ("sc-rckit", &[])]);
        let t = table("[family-exceptions]\n\"craft-db -> sc-rckit\" = \"wire data moves\"\n");
        assert_eq!(family_violations(&t, &m), Vec::<String>::new());
        let gone = meta(&[("craft-db", &[]), ("sc-rckit", &[])]);
        let v = family_violations(&t, &gone);
        assert!(v.len() == 1 && v[0].contains("take it out"), "{v:?}");
        let t = table("[family-exceptions]\n\"craft-db -> sc-rckit\" = \" \"\n");
        let v = family_violations(&t, &m);
        assert!(v.len() == 1 && v[0].contains("what removes it"), "{v:?}");
    }

    #[test]
    fn same_layer_needs_an_entry() {
        let t = table("[layers]\nsc-io = 2\ncraft-kernel = 2\n");
        let m = meta(&[("sc-io", &["craft-kernel"]), ("craft-kernel", &[])]);
        assert_eq!(violations(&t, &m).len(), 1);
        let t = table(
            "[layers]\nsc-io = 2\ncraft-kernel = 2\n[same-layer]\nsc-io = [\"craft-kernel\"]\n",
        );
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
        let t = table("[no-layer]\nxtask = \"tooling\"\n");
        let m = meta(&[("craft-core", &[]), ("xtask", &[])]);
        assert_eq!(violations(&t, &m).len(), 1);
    }

    // ---- the equivalence group, against the real table ----

    /// The table of `layers.toml`: the tests below seed their failures on it, so a change of
    /// the table that lets a forbidden edge pass fails them.
    fn real() -> Table {
        let path = crate::xtask_dir().join("layers.toml");
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{e}"));
        table(&text)
    }

    fn equiv(t: &Table) -> &Isolated {
        &t.isolated["equiv"]
    }

    /// The group crates that may depend on workspace crates.
    fn open_crates(t: &Table) -> Vec<String> {
        equiv(t).allow.keys().cloned().collect()
    }

    /// The crates of the group: the open ones and the closed ones.
    fn group_crates(t: &Table) -> Vec<String> {
        let mut v = open_crates(t);
        v.extend(equiv(t).closed.keys().cloned());
        v
    }

    /// Every crate of the table, each depending on exactly what the table lets it reach:
    /// a crate outside the group on its `shared` list, a crate of the group on nothing.
    /// `extra` replaces the dependencies of the crates it names.
    fn world(t: &Table, extra: &[(String, Vec<String>)]) -> Metadata {
        let mut names: BTreeSet<String> = t.layers.keys().cloned().collect();
        names.extend(group_crates(t));
        let iso = equiv(t);
        let packages = names
            .iter()
            .map(|name| {
                let deps: Vec<String> = match extra.iter().find(|(n, _)| n == name) {
                    Some((_, deps)) => deps.clone(),
                    None => iso.shared.get(name).cloned().unwrap_or_default(),
                };
                Package {
                    id: name.clone(),
                    name: name.clone(),
                    dependencies: deps
                        .iter()
                        .map(|d| match d.split_once(':') {
                            Some((kind, name)) => Dependency {
                                name: name.to_owned(),
                                kind: Some(kind.to_owned()),
                                ..Default::default()
                            },
                            None => Dependency {
                                name: d.clone(),
                                kind: None,
                                ..Default::default()
                            },
                        })
                        .collect(),
                    ..Default::default()
                }
            })
            .collect();
        Metadata {
            packages,
            workspace_members: names.into_iter().collect(),
        }
    }

    fn found(t: &Table, extra: &[(String, Vec<String>)]) -> Vec<String> {
        isolated_violations(t, &world(t, extra))
    }

    fn one(name: &str, deps: &[&str]) -> (String, Vec<String>) {
        (
            name.to_owned(),
            deps.iter().map(|d| (*d).to_owned()).collect(),
        )
    }

    fn found_one(t: &Table, name: &str, deps: &[&str]) -> Vec<String> {
        found(t, &[one(name, deps)])
    }

    #[test]
    fn sc_equiv_model_may_read_liberty_but_not_use_sc_io() {
        let t = real();
        let v = found_one(&t, "craft-model", &["craft-liberty", "craft-format"]);
        assert_eq!(v, Vec::<String>::new());
        let v = found_one(&t, "craft-model", &["sc-io"]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("craft-model -> sc-io"), "{v:?}");
    }

    #[test]
    fn real_table_names_workspace_crates_only() {
        let t = real();
        // The world holds every crate the table names; no configuration line is reported.
        assert_eq!(found(&t, &[]), Vec::<String>::new());
    }

    #[test]
    fn every_group_crate_may_use_its_whole_allow_list() {
        let t = real();
        let iso = equiv(&t);
        for name in open_crates(&t) {
            let mut deps: Vec<String> = iso.allow[&name].clone();
            deps.extend(iso.dev_allow.iter().map(|d| format!("dev:{d}")));
            deps.extend(
                group_crates(&t)
                    .into_iter()
                    .filter(|g| *g != name && !iso.closed.contains_key(g)),
            );
            let extra = [(name.clone(), deps)];
            assert_eq!(found(&t, &extra), Vec::<String>::new(), "{name}");
        }
    }

    /// The crates that no group crate may use: the table's forbidden ones, the crates above
    /// the forbidden layer, and `sc-timing`, which no list names.
    fn forbidden_crates(t: &Table) -> Vec<String> {
        let iso = equiv(t);
        let mut v: Vec<String> = iso.forbidden.clone();
        let above: Vec<String> = t
            .layers
            .iter()
            .filter(|(n, l)| {
                iso.forbidden_layer.is_some_and(|min| **l >= min) && !iso.forbidden.contains(n)
            })
            .map(|(n, _)| n.clone())
            .collect();
        v.extend(above);
        v.push("sc-timing".to_owned());
        v
    }

    #[test]
    fn forbidden_crates_fail_as_direct_and_dev_edges_of_every_group_crate() {
        let t = real();
        let forbidden = forbidden_crates(&t);
        assert!(forbidden.len() >= 11, "{forbidden:?}");
        for krate in open_crates(&t) {
            for bad in &forbidden {
                for kind in ["", "dev:", "build:"] {
                    let dep = format!("{kind}{bad}");
                    let v = found_one(&t, &krate, &[dep.as_str()]);
                    assert!(
                        v.iter()
                            .any(|s| s.contains(&format!("{krate} reaches {bad}"))),
                        "{krate} -> {dep}: {v:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn forbidden_crates_name_the_group_in_the_message() {
        let t = real();
        let v = found_one(&t, "fc-rtl", &["craft-frontend"]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("forbidden to the group"), "{v:?}");
        assert!(v[0].contains("fc-rtl -> craft-frontend"), "{v:?}");
        // A crate that no list names says so.
        let v = found_one(&t, "fc-rtl", &["sc-timing"]);
        assert!(v[0].contains("not on its allow list"), "{v:?}");
    }

    #[test]
    fn sc_word_only_for_the_word_mapping() {
        let t = real();
        for krate in open_crates(&t) {
            let v = found_one(&t, &krate, &["craft-word"]);
            if krate == "craft-word-model" {
                assert_eq!(v, Vec::<String>::new(), "{v:?}");
            } else {
                assert!(
                    v.iter()
                        .any(|s| s.contains(&format!("{krate} reaches craft-word"))),
                    "{krate}: {v:?}"
                );
            }
            let v = found_one(&t, &krate, &["dev:craft-word"]);
            assert_eq!(v.is_empty(), krate == "craft-word-model", "{krate}: {v:?}");
        }
    }

    #[test]
    fn the_solver_only_for_the_search_and_no_combinational_check() {
        let t = real();
        for krate in open_crates(&t) {
            let v = found_one(&t, &krate, &["craft-sat"]);
            assert_eq!(
                v.is_empty(),
                krate == "fc-search",
                "{krate} -> craft-sat: {v:?}"
            );
            for dep in ["sc-check", "craft-bit"] {
                let v = found_one(&t, &krate, &[dep]);
                assert!(
                    v.iter()
                        .any(|s| s.contains(&format!("{krate} reaches {dep}"))),
                    "{krate}: {v:?}"
                );
            }
        }
    }

    #[test]
    fn sc_equiv_reaches_the_solver_through_the_search_only() {
        let t = real();
        let v = found_one(&t, "fc-equiv", &["craft-sat"]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("fc-equiv reaches craft-sat"), "{v:?}");
        // The same through the search passes.
        let m = found_one(&t, "fc-equiv", &["fc-search"]);
        assert_eq!(m, Vec::<String>::new());
        let v = found_one(&t, "fc-search", &["craft-sat", "craft-kernel", "craft-sim"]);
        assert_eq!(v, Vec::<String>::new());
        // The runner and the kernel are the checker's own.
        let v = found_one(
            &t,
            "fc-equiv",
            &["craft-worker", "craft-kernel", "craft-api"],
        );
        assert_eq!(v, Vec::<String>::new());
    }

    #[test]
    fn slang_and_worker_only_for_the_rtl_reader_and_the_runner() {
        let t = real();
        for (krate, ok) in [
            ("fc-rtl", true),
            ("craft-model", false),
            ("craft-word-model", false),
            ("fc-search", false),
        ] {
            let v = found_one(&t, krate, &["craft-slang", "craft-worker"]);
            assert_eq!(v.is_empty(), ok, "{krate}: {v:?}");
        }
        let v = found_one(&t, "fc-equiv", &["craft-slang"]);
        assert_eq!(v.len(), 1, "{v:?}");
    }

    #[test]
    fn shared_crates_may_not_grow_forbidden_edges() {
        let t = real();
        // The edge that each shared crate must not have, and a group crate that uses it.
        for (shared, bad, krate) in [
            ("craft-worker", "craft-frontend", "fc-rtl"),
            ("craft-liberty", "sc-libbuild", "craft-model"),
            ("craft-slang", "craft-frontend", "fc-rtl"),
            ("craft-prove", "sc-synth", "fc-equiv"),
            ("craft-kernel", "sc-timing", "fc-equiv"),
            ("craft-aiger", "craft-db", "craft-model-aig"),
            ("craft-sat", "sc-check", "fc-search"),
        ] {
            let mut grown: Vec<&str> = equiv(&t).shared[shared]
                .iter()
                .map(String::as_str)
                .collect();
            grown.push(bad);
            let uses: Vec<&str> = equiv(&t).allow[krate].iter().map(String::as_str).collect();
            let v = found(&t, &[one(shared, &grown), one(krate, &uses)]);
            assert!(
                v.iter()
                    .any(|s| s.contains(&format!("{krate} -> {shared} -> {bad}"))
                        || s.contains(&format!("{shared} -> {bad}"))),
                "{shared} -> {bad} reached from {krate}: {v:?}"
            );
            // Without the grown edge the same world passes.
            let v = found(&t, &[one(krate, &uses)]);
            assert_eq!(v, Vec::<String>::new(), "{krate}");
        }
    }

    #[test]
    fn shared_edge_message_names_the_chain() {
        let t = real();
        let io: Vec<&str> = vec!["craft-api", "craft-format", "craft-text", "sc-libbuild"];
        let extra = [
            one("craft-liberty", &io),
            one("craft-model", &["craft-liberty"]),
        ];
        let v = found(&t, &extra);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("craft-model -> craft-liberty -> sc-libbuild"),
            "{v:?}"
        );
        assert!(v[0].contains("forbidden to the group"), "{v:?}");
    }

    #[test]
    fn shared_edge_that_is_not_forbidden_but_unlisted_fails() {
        // `craft-liberty` -> `craft-word` is an edge that no table names.
        let t = real();
        let extra = [
            one(
                "craft-liberty",
                &["craft-api", "craft-format", "craft-text", "craft-word"],
            ),
            one("craft-model", &["craft-liberty"]),
        ];
        let v = found(&t, &extra);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("through craft-liberty, which may not depend on it"),
            "{v:?}"
        );
    }

    #[test]
    fn a_non_member_package_with_a_workspace_name_is_reported() {
        fn reaches(t: &Table, m: &Metadata) -> Vec<String> {
            isolated_violations(t, m)
                .into_iter()
                .filter(|s| s.contains(" reaches "))
                .collect()
        }
        // A remote or renamed package named `sc-synth` is not in `workspace_members`, so the
        // walk cannot follow it. It is reported where it is named.
        let t = real();
        let mut m = world(&t, &[]);
        m.packages.retain(|p| p.name != "sc-synth");
        m.workspace_members.retain(|n| n != "sc-synth");
        m.packages.push(Package {
            id: "remote+sc-synth".to_owned(),
            name: "sc-synth".to_owned(),
            dependencies: vec![],
            ..Default::default()
        });
        for p in &mut m.packages {
            if p.name == "craft-model" {
                p.dependencies.push(Dependency {
                    name: "sc-synth".to_owned(),
                    kind: None,
                    ..Default::default()
                });
            }
        }
        // The table names `sc-synth`, which this world lacks as a member: that line is not
        // the one under test.
        let v = reaches(&t, &m);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("craft-model reaches sc-synth"), "{v:?}");
        assert!(v[0].contains("not a workspace member"), "{v:?}");
        // Through a crate that the group reaches, too.
        for p in &mut m.packages {
            if p.name == "craft-model" {
                p.dependencies.pop();
                p.dependencies.push(Dependency {
                    name: "craft-liberty".to_owned(),
                    kind: None,
                    ..Default::default()
                });
            }
            if p.name == "craft-liberty" {
                p.dependencies.push(Dependency {
                    name: "sc-synth".to_owned(),
                    kind: None,
                    ..Default::default()
                });
            }
        }
        let v = reaches(&t, &m);
        assert!(
            v.iter()
                .any(|s| s.contains("craft-liberty -> sc-synth")
                    && s.contains("not a workspace member")),
            "{v:?}"
        );
    }

    fn mutation_world(kind: Option<&str>, features: &[&str]) -> Metadata {
        Metadata {
            packages: vec![Package {
                id: "fc-equiv-x".to_owned(),
                name: "fc-equiv-x".to_owned(),
                dependencies: vec![Dependency {
                    name: MUTATION_CRATE.to_owned(),
                    kind: kind.map(str::to_owned),
                    features: features.iter().map(|f| (*f).to_owned()).collect(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            workspace_members: vec!["fc-equiv-x".to_owned()],
        }
    }

    #[test]
    fn mutation_feature_only_through_dev_edges() {
        // The dev edge is the one allowed way.
        let dev = mutation_world(Some("dev"), &[MUTATION_FEATURE]);
        assert_eq!(mutation_feature_violations(&dev), Vec::<String>::new());
        // A seeded normal edge and a build edge must fail.
        for kind in [None, Some("build")] {
            let v = mutation_feature_violations(&mutation_world(kind, &[MUTATION_FEATURE]));
            assert_eq!(v.len(), 1, "{v:?}");
            assert!(v[0].contains("only a dev-dependency may"), "{v:?}");
        }
        // Another feature of the crate is not the concern of this check.
        assert_eq!(
            mutation_feature_violations(&mutation_world(None, &["other"])),
            Vec::<String>::new()
        );
        // A feature that forwards it fails too, in the strong and the weak form.
        for item in [
            format!("{MUTATION_CRATE}/{MUTATION_FEATURE}"),
            format!("{MUTATION_CRATE}?/{MUTATION_FEATURE}"),
        ] {
            let mut m = mutation_world(None, &[]);
            m.packages[0]
                .features
                .insert("fault".to_owned(), vec![item]);
            let v = mutation_feature_violations(&m);
            assert_eq!(v.len(), 1, "{v:?}");
            assert!(v[0].contains("forwards"), "{v:?}");
        }
        // Forwarding through a renamed dependency fails.
        let mut m = mutation_world(None, &[]);
        m.packages[0].dependencies[0].rename = Some("m".to_owned());
        m.packages[0]
            .features
            .insert("f".to_owned(), vec![format!("m/{MUTATION_FEATURE}")]);
        let v = mutation_feature_violations(&m);
        assert_eq!(v.len(), 1, "{v:?}");
        // A feature of another dependency of the same name is not the crate.
        m.packages[0]
            .features
            .insert("g".to_owned(), vec![format!("other/{MUTATION_FEATURE}")]);
        assert_eq!(mutation_feature_violations(&m).len(), 1);
        // The crate's own features: the feature itself is fine, `default` and any chain
        // to it are not.
        let own = |features: &[(&str, &[&str])]| Metadata {
            packages: vec![Package {
                id: MUTATION_CRATE.to_owned(),
                name: MUTATION_CRATE.to_owned(),
                features: features
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), v.iter().map(|x| (*x).to_owned()).collect()))
                    .collect(),
                ..Default::default()
            }],
            workspace_members: vec![MUTATION_CRATE.to_owned()],
        };
        assert_eq!(
            mutation_feature_violations(&own(&[(MUTATION_FEATURE, &[])])),
            Vec::<String>::new()
        );
        let v = mutation_feature_violations(&own(&[
            (MUTATION_FEATURE, &[]),
            ("default", &[MUTATION_FEATURE]),
        ]));
        assert_eq!(v.len(), 1, "{v:?}");
        let v = mutation_feature_violations(&own(&[
            (MUTATION_FEATURE, &[]),
            ("default", &["a"]),
            ("a", &[MUTATION_FEATURE]),
        ]));
        assert_eq!(v.len(), 2, "{v:?}");
    }

    #[test]
    fn dev_allow_crate_is_not_a_normal_dependency() {
        let t = real();
        let v = found_one(&t, "craft-model", &["dev:craft-alloc-probe"]);
        assert_eq!(v, Vec::<String>::new());
        let v = found_one(&t, "craft-model", &["craft-alloc-probe"]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("dev-dependency only"), "{v:?}");
        let v = found_one(&t, "craft-model", &["build:craft-alloc-probe"]);
        assert_eq!(v.len(), 1, "{v:?}");
    }

    #[test]
    fn closed_crate_with_workspace_dependency_is_a_violation() {
        let t = real();
        for dep in [
            "craft-api",
            "craft-aiger",
            "dev:craft-api",
            "craft-model-aig",
            "dev:craft-alloc-probe",
        ] {
            let v = found_one(&t, "fc-cert", &[dep]);
            assert_eq!(v.len(), 1, "{dep}: {v:?}");
            assert!(v[0].contains("fc-cert is closed"), "{v:?}");
        }
        for deps in [&[][..], &["craft-lrat"]] {
            assert_eq!(found_one(&t, "fc-cert", deps), Vec::<String>::new());
        }
        // The crate that it may use has to stay without a workspace crate.
        let extra = [
            one("fc-cert", &["craft-lrat"]),
            one("craft-lrat", &["craft-core"]),
        ];
        let v = found(&t, &extra);
        assert!(
            v.iter().any(|v| v.contains("craft-lrat -> craft-core")),
            "{v:?}"
        );
    }

    #[test]
    fn group_crates_may_use_group_crates() {
        let t = real();
        let v = found_one(&t, "fc-rtl", &["craft-model"]);
        assert_eq!(v, Vec::<String>::new());
        // A group crate is not entered from another: what the model reaches counts for the
        // model alone.
        let extra = [
            one("fc-rtl", &["craft-model"]),
            one("craft-model", &["craft-frontend"]),
        ];
        let v = found(&t, &extra);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("craft-model reaches craft-frontend"), "{v:?}");
    }

    #[test]
    fn dev_edges_count_from_root_only() {
        // `craft-db`, reached through `craft-word`, has a dev-dependency on `craft-frontend`. Only the
        // dev edges of a group crate itself are followed, so this passes.
        let t = real();
        let extra = [
            one(
                "craft-db",
                &[
                    "craft-core",
                    "craft-api",
                    "craft-mmap",
                    "dev:craft-frontend",
                ],
            ),
            one("craft-model", &["craft-liberty"]),
        ];
        assert_eq!(found(&t, &extra), Vec::<String>::new());
    }

    #[test]
    fn new_crate_missing_from_the_lists_is_denied() {
        let t = real();
        // A new group crate that no allow list names may use no workspace crate.
        let mut with_new = world(&t, &[]);
        with_new.packages.push(Package {
            id: "fc-equiv-new".to_owned(),
            name: "fc-equiv-new".to_owned(),
            dependencies: vec![Dependency {
                name: "craft-api".to_owned(),
                kind: None,
                ..Default::default()
            }],
            ..Default::default()
        });
        with_new.workspace_members.push("fc-equiv-new".to_owned());
        // Not listed in `members`: a look-alike, refused by name.
        let v = isolated_violations(&t, &with_new);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("fc-equiv-new starts with `fc-`"), "{v:?}");
        // Listed, but with no allow list.
        let mut listed = real();
        let iso = listed
            .isolated
            .get_mut("equiv")
            .unwrap_or_else(|| panic!("equiv"));
        iso.members.push("fc-equiv-new".to_owned());
        let v = isolated_violations(&listed, &with_new);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("fc-equiv-new has no allow list"), "{v:?}");
        // A new crate outside the group, used by a group crate, is on no list.
        let mut with_new = world(&t, &[one("craft-model", &["sc-newcrate"])]);
        with_new.packages.push(Package {
            id: "sc-newcrate".to_owned(),
            name: "sc-newcrate".to_owned(),
            dependencies: vec![],
            ..Default::default()
        });
        with_new.workspace_members.push("sc-newcrate".to_owned());
        let v = isolated_violations(&t, &with_new);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("craft-model reaches sc-newcrate"), "{v:?}");
        assert!(v[0].contains("not on its allow list"), "{v:?}");
        // A new crate that an allowed crate gains is not on its `shared` list.
        let mut with_new = world(
            &t,
            &[one(
                "craft-liberty",
                &["craft-api", "craft-format", "craft-text", "sc-newcrate"],
            )],
        );
        with_new.packages.push(Package {
            id: "sc-newcrate".to_owned(),
            name: "sc-newcrate".to_owned(),
            dependencies: vec![],
            ..Default::default()
        });
        with_new.workspace_members.push("sc-newcrate".to_owned());
        // Reached from a group crate that uses `craft-liberty`.
        for p in &mut with_new.packages {
            if p.name == "craft-model" {
                p.dependencies.push(Dependency {
                    name: "craft-liberty".to_owned(),
                    kind: None,
                    ..Default::default()
                });
            }
        }
        let v = isolated_violations(&t, &with_new);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-newcrate"), "{v:?}");
        // A crate that is reached and has no `shared` list is refused once it has an edge.
        let mut t2 = real();
        t2.isolated
            .get_mut("equiv")
            .unwrap_or_else(|| panic!("equiv"))
            .shared
            .remove("craft-liberty");
        let v = found(
            &t2,
            &[
                one("craft-model", &["craft-liberty"]),
                one("craft-liberty", &["craft-api"]),
            ],
        );
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("craft-liberty, which has no `shared` list"),
            "{v:?}"
        );
        // A reached leaf crate (no workspace dependency) without a `shared` list is refused too.
        let mut t3 = real();
        t3.isolated
            .get_mut("equiv")
            .unwrap_or_else(|| panic!("equiv"))
            .shared
            .remove("craft-text");
        let v = found(&t3, &[one("craft-model", &["craft-liberty"])]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("craft-text, which has no `shared` list"),
            "{v:?}"
        );
    }

    #[test]
    fn table_names_must_be_workspace_crates_and_not_both_forbidden_and_allowed() {
        let mut t = real();
        let iso = t
            .isolated
            .get_mut("equiv")
            .unwrap_or_else(|| panic!("equiv"));
        iso.allow
            .get_mut("craft-model")
            .unwrap_or_else(|| panic!("model"))
            .push("sc-nope".to_owned());
        let v = found(&t, &[]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("sc-nope in [isolated.equiv] is not a workspace crate"),
            "{v:?}"
        );
        let mut t = real();
        let iso = t
            .isolated
            .get_mut("equiv")
            .unwrap_or_else(|| panic!("equiv"));
        iso.allow
            .get_mut("craft-model")
            .unwrap_or_else(|| panic!("model"))
            .push("craft-frontend".to_owned());
        let v = found(&t, &[]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("craft-frontend is forbidden"), "{v:?}");
    }

    /// What cargo reports for an edge of a group crate that renames a workspace crate: the
    /// package name stays in `name` and the name in the source is in `rename`. A rename that
    /// the manifest inherits from `[workspace.dependencies]` looks the same.
    #[test]
    fn renamed_dependency_is_refused() {
        let json = r#"{
            "workspace_members": ["a", "b"],
            "packages": [
                {"id": "a", "name": "craft-word-model", "dependencies": [
                    {"name": "craft-word", "rename": "foo", "kind": null}]},
                {"id": "b", "name": "craft-word", "dependencies": []}
            ]}"#;
        let m: Metadata = serde_json::from_str(json).unwrap_or_else(|e| panic!("{e}"));
        let t = real();
        let v = isolated_violations(&t, &m);
        assert!(
            v.iter()
                .any(|s| s
                    .contains("craft-word-model renames the workspace crate craft-word as `foo`")),
            "{v:?}"
        );
        // The edge is on the allow list and still refused: the rename is the finding.
        let v: Vec<&String> = v.iter().filter(|s| s.contains("reaches")).collect();
        assert!(v.is_empty(), "{v:?}");
        // A rename of a crate outside the workspace is none of the scan's business.
        let json = r#"{
            "workspace_members": ["a"],
            "packages": [
                {"id": "a", "name": "craft-word-model", "dependencies": [
                    {"name": "serde_json", "rename": "sj", "kind": null}]}
            ]}"#;
        let m: Metadata = serde_json::from_str(json).unwrap_or_else(|e| panic!("{e}"));
        let v = isolated_violations(&t, &m);
        assert!(v.iter().all(|s| !s.contains("renames")), "{v:?}");
    }

    /// A rename on every edge of every group crate to every workspace crate: all refused.
    #[test]
    fn a_rename_of_any_workspace_crate_is_refused_for_every_group_crate() {
        let t = real();
        let names: Vec<String> = t.layers.keys().cloned().collect();
        for krate in group_crates(&t) {
            for target in &names {
                let mut m = world(&t, &[]);
                for p in &mut m.packages {
                    if p.name == krate {
                        p.dependencies.push(Dependency {
                            name: target.clone(),
                            rename: Some("alias".to_owned()),
                            ..Dependency::default()
                        });
                    }
                }
                let v = isolated_violations(&t, &m);
                assert!(
                    v.iter()
                        .any(|s| s
                            .contains(&format!("{krate} renames the workspace crate {target} as"))),
                    "{krate} -> {target}: {v:?}"
                );
            }
        }
    }

    /// Two workspace packages at `dir/<name>/Cargo.toml` with a path dependency of the first.
    fn shim_world(dep_path: &str, dep_source: Option<&str>) -> Metadata {
        let json = format!(
            r#"{{
            "workspace_members": ["a", "b"],
            "packages": [
                {{"id": "a", "name": "craft-word-model",
                  "manifest_path": "/w/crates/craft-word-model/Cargo.toml",
                  "dependencies": [{{"name": "craft-word", "kind": null,
                    "source": {}, "path": "{dep_path}"}}]}},
                {{"id": "b", "name": "craft-word",
                  "manifest_path": "/w/crates/craft-word/Cargo.toml", "dependencies": []}}
            ]}}"#,
            dep_source.map_or("null".to_owned(), |s| format!("\"{s}\""))
        );
        serde_json::from_str(&json).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn a_path_dependency_that_is_not_the_workspace_crate_is_refused() {
        let t = real();
        let own = |m: &Metadata| -> Vec<String> {
            isolated_violations(&t, m)
                .into_iter()
                .filter(|s| s.contains("by the path"))
                .collect()
        };
        // The real directory of the workspace crate.
        assert_eq!(
            own(&shim_world("/w/crates/craft-word", None)),
            Vec::<String>::new()
        );
        // A shim of the same package name in another directory, and one that is no member.
        let v = own(&shim_world(
            "/w/crates/craft-word-model/shim/craft-word",
            None,
        ));
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("craft-word-model depends on craft-word by the path"),
            "{v:?}"
        );
        assert!(
            v[0].contains("not the workspace crate of that name"),
            "{v:?}"
        );
        assert_eq!(own(&shim_world("/elsewhere/craft-word", None)).len(), 1);
        // A registry package is not a path dependency; it has its own finding.
        let v = own(&shim_world(
            "/w/crates/craft-word-model/shim",
            Some("registry+https://github.com/rust-lang/crates.io-index"),
        ));
        assert_eq!(v, Vec::<String>::new());
    }

    #[test]
    fn a_path_dependency_on_a_crate_that_is_no_member_is_refused() {
        let t = real();
        let json = r#"{
            "workspace_members": ["a"],
            "packages": [
                {"id": "a", "name": "craft-model",
                 "manifest_path": "/w/crates/craft-model/Cargo.toml",
                 "dependencies": [{"name": "helper", "kind": null,
                   "source": null, "path": "/w/crates/craft-model/helper"}]}
            ]}"#;
        let m: Metadata = serde_json::from_str(json).unwrap_or_else(|e| panic!("{e}"));
        let v: Vec<String> = isolated_violations(&t, &m)
            .into_iter()
            .filter(|s| s.contains("by the path"))
            .collect();
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("craft-model depends on helper"), "{v:?}");
    }

    // ---- the source scan ----

    /// The workspace crates by Rust name: every crate of the table and of the group.
    fn idents(t: &Table) -> BTreeMap<String, String> {
        let mut names: BTreeSet<String> = t.layers.keys().cloned().collect();
        names.extend(group_crates(t));
        names
            .into_iter()
            .map(|n| (n.replace('-', "_"), n))
            .collect()
    }

    /// The messages for `text` as a file of the group crate `krate`. The text is statements
    /// and items; it goes into a function body on the first line, so lines stay as written.
    fn scan(krate: &str, rel: &str, text: &str) -> Vec<String> {
        let t = real();
        let idents = idents(&t);
        let scope = scan::Scope::new(equiv(&t), krate, &idents);
        let wrapped = format!("fn wrapped() {{ {text}\n}}");
        scan::scan_rust(&scope, Path::new(rel), rel, &wrapped)
    }

    #[test]
    fn source_scan_refuses_forbidden_path() {
        let v = scan(
            "craft-model",
            "src/lib.rs",
            "// header\nuse sc_synth::Foo;\n",
        );
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].starts_with("src/lib.rs:2:"), "{v:?}");
        assert!(
            v[0].contains("`sc_synth` is not a crate that craft-model may use"),
            "{v:?}"
        );
        // In an expression, a type, a pattern, a bound and a visibility.
        for text in [
            "let x = sc_timing::f();",
            "let x: sc_timing::T;",
            "match x { sc_timing::E::A => {} _ => {} }",
            "fn f<T: sc_timing::Tr>() {}",
            "struct S { pub(in sc_timing::m) f: u8 }",
            "impl sc_timing::Tr for S {}",
            "#[sc_timing::attr] struct S;",
            "#[derive(sc_timing::D)] struct S;",
        ] {
            let v = scan("craft-model", "src/a.rs", text);
            assert!(
                v.iter()
                    .any(|m| m.contains("`sc_timing` is not a crate that")),
                "{text}: {v:?}"
            );
        }
        // A closed crate may name only itself.
        assert_eq!(scan("fc-cert", "src/a.rs", "use craft_api::Code;").len(), 1);
        assert_eq!(
            scan("fc-cert", "src/a.rs", "use craft_model_aig::X;").len(),
            1
        );
        assert_eq!(scan("fc-cert", "src/a.rs", "use craft_aiger::X;").len(), 1);
        assert_eq!(scan("fc-cert", "src/a.rs", "use fc_cert::X;").len(), 0);
        // Raw identifiers and leading colons are the same name.
        assert_eq!(
            scan("craft-model", "src/a.rs", "use ::sc_synth::X;").len(),
            1
        );
        assert_eq!(
            scan("craft-model", "src/a.rs", "use r#sc_synth::X;").len(),
            1
        );
    }

    #[test]
    fn source_scan_follows_the_allow_list_of_the_crate() {
        // Each crate may name what its list has, and a crate of another list is refused.
        let t = real();
        let iso = equiv(&t);
        let every: BTreeSet<&str> = iso.allow.values().flatten().map(String::as_str).collect();
        assert!(every.contains("craft-api"));
        for krate in open_crates(&t) {
            for name in &every {
                let text = format!("let _ = {}::x;", name.replace('-', "_"));
                let v: Vec<String> = scan(&krate, "src/a.rs", &text)
                    .into_iter()
                    .filter(|s| s.contains("is not a crate that"))
                    .collect();
                // A dev-allow crate is nameable by every crate of the group.
                let listed = iso.allow[&krate].iter().any(|a| a == name)
                    || iso.dev_allow.iter().any(|a| a == name);
                assert_eq!(v.is_empty(), listed, "{krate} naming {name}: {v:?}");
            }
        }
        // `craft_alloc_probe` is for tests of every crate.
        assert_eq!(
            scan(
                "craft-model",
                "tests/a.rs",
                "use craft_alloc_probe::Counting;"
            ),
            Vec::<String>::new()
        );
    }

    /// `craft-api` is plumbing that every group crate but the closed one may use.
    #[test]
    fn sc_api_is_open_to_every_group_crate_but_the_closed_one() {
        let t = real();
        for krate in open_crates(&t) {
            assert!(
                equiv(&t).allow[&krate].iter().any(|a| a == "craft-api"),
                "{krate}"
            );
            assert_eq!(
                scan(&krate, "src/a.rs", "use craft_api::diag::Code;"),
                Vec::<String>::new()
            );
        }
        assert!(!equiv(&t).paths.contains_key("craft-api"));
        assert_eq!(scan("fc-cert", "src/a.rs", "use craft_api::Code;").len(), 1);
    }

    /// The hits of the path scan in `text`: a path that is not allowed, a mention without a
    /// path, and a mention that names no path. The name check (`is not a crate that`) is
    /// another message and is left out.
    fn bans(krate: &str, text: &str) -> Vec<String> {
        scan(krate, "src/a.rs", text)
            .into_iter()
            .filter(|s| {
                s.contains("is not an allowed path of") || s.contains("is used without a path")
            })
            .collect()
    }

    /// Every text is one hit that names `want`.
    fn one_hit(krate: &str, texts: &[String], want: &str) {
        for text in texts {
            let v = bans(krate, text);
            assert_eq!(v.len(), 1, "{text}: {v:?}");
            assert!(v[0].contains(want), "{text}: {v:?}");
        }
    }

    fn none(krate: &str, texts: &[&str]) {
        for text in texts {
            assert_eq!(bans(krate, text), Vec::<String>::new(), "{text}");
        }
    }

    fn each_hits(krate: &str, texts: &[&str]) {
        for text in texts {
            let v = bans(krate, text);
            assert!(!v.is_empty(), "{krate}: {text}");
        }
    }

    #[test]
    fn sc_word_paths_are_the_listed_ones_only() {
        for item in ["eval", "eval_parallel", "verify", "seqname", "bit_names"] {
            let texts: Vec<String> = vec![
                format!("use craft_word::{item}::X;"),
                format!("use craft_word::{item};"),
                format!("let v = craft_word::{item}::run(a);"),
                format!("use craft_word::{{text::parse, {item}}};"),
                format!("use craft_word::{{WordIr,\n    {item}::X }};"),
                format!("use ::craft_word::{item};"),
                format!("let t = craft_word :: {item}::X;"),
            ];
            one_hit("craft-word-model", &texts, &format!("`craft_word::{item}"));
        }
        // The root re-exports of the evaluators, the verifier and the bit names are paths of
        // their own: only the listed first segments are allowed.
        for item in [
            "Evaluator",
            "ParallelEvaluator",
            "eval_comb",
            "OneHotProver",
            "StructuralProver",
            "VerifyOptions",
            "OneHot",
            "Report",
            "bit_count",
            "overlap",
            "Overlaps",
            "parse",
            "print",
            "Bits",
            "ir",
        ] {
            let texts = vec![
                format!("use craft_word::{item};"),
                format!("use craft_word::{{WordIr, {item}}};"),
                format!("let x = craft_word::{item}::new();"),
            ];
            one_hit("craft-word-model", &texts, &format!("`craft_word::{item}"));
        }
        none(
            "craft-word-model",
            &[
                "use craft_word::text::parse;",
                "use craft_word::{text::parse_with, WordIr, OpKind};",
                "use craft_word::{OpKind, codes::WRD0104, text::parse};",
                "let w = craft_word::text::parse(src);",
                "use craft_word::codes::WRD0104;",
                "use craft_word::{OpId, ValueId, StrId, WModuleId, OpSpec, Pred, Reset, ResetKind};",
                "use craft_word::text::Detached;",
            ],
        );
        // The rest of the text module is not listed: the printer, the comparison, the sinks.
        one_hit(
            "craft-word-model",
            &[
                "use craft_word::text;".to_owned(),
                "use craft_word::text::print;".to_owned(),
                "use craft_word::text::structurally_equal;".to_owned(),
            ],
            "`craft_word::",
        );
        // Names that only start like a listed one are other names.
        one_hit(
            "craft-word-model",
            &[
                "use craft_word::textual::A;".to_owned(),
                "use craft_word::WordIrs;".to_owned(),
            ],
            "is not an allowed path",
        );
    }

    #[test]
    fn a_mention_without_a_listed_path_is_a_hit() {
        for text in [
            "use craft_word as w;",
            "use ::craft_word as w;",
            "use {craft_word as w};",
            "extern crate craft_word as w;",
            "extern crate craft_word;",
            "pub use craft_word;",
            "let c = craft_word;",
            "use craft_word::*;",
            "use craft_word::{self, WordIr};",
            "use craft_word::{WordIr, *};",
            "use craft_word::{};",
        ] {
            assert_eq!(bans("craft-word-model", text).len(), 1, "{text}");
        }
        let v = bans(
            "craft-word-model",
            "use {craft_word::WordIr, craft_word as w};",
        );
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("is used without a path"), "{v:?}");
        // The other rules the same.
        for (krate, name) in [
            ("fc-search", "craft_sat"),
            ("fc-search", "craft_kernel"),
            ("craft-model", "sc_io"),
            ("craft-model", "craft_liberty"),
            ("craft-model", "craft_db"),
            ("fc-rtl", "craft_frontend"),
            ("craft-model", "craft_bit"),
        ] {
            for text in [
                format!("use {name} as x;"),
                format!("use ::{name} as x;"),
                format!("use {{{name} as x}};"),
                format!("extern crate {name} as x;"),
                format!("use {name}::*;"),
                format!("use {name}::{{self}};"),
            ] {
                assert_eq!(bans(krate, &text).len(), 1, "{krate}: {text}");
            }
        }
    }

    #[test]
    fn module_imports_are_hits() {
        // A module that only leads to an allowed path is not an allowed path: its uses could
        // not be told from the uses of another module of the same name.
        for (text, want) in [
            (
                "use craft_verilog::{self, Netlist};",
                "`craft_verilog::self`",
            ),
            (
                "use craft_verilog::read::{self, read};",
                "is not an allowed path",
            ),
            ("use craft_verilog as v;", "is used without a path"),
            ("use craft_liberty as lib;", "is used without a path"),
            ("use craft_liberty::model::*;", "is not an allowed path"),
            ("use craft_verilog::model::*;", "is not an allowed path"),
            ("use craft_verilog::*;", "`craft_verilog`"),
        ] {
            let v = bans("fc-netlist", text);
            assert_eq!(v.len(), 1, "{text}: {v:?}");
            assert!(v[0].contains(want), "{text}: {v:?}");
        }
        // Spelled out, the same items are allowed.
        none(
            "fc-netlist",
            &[
                "use craft_verilog::read;",
                "use craft_verilog::read::read;",
                "use craft_verilog::{Netlist, Module, model::Instance};",
                "use craft_verilog::model::Netlist;",
                "use craft_liberty::expr::Expr;",
                "use craft_liberty::{read, Library};",
                "use craft_liberty::{model};",
                "let n = craft_verilog::read(src);",
            ],
        );
        none(
            "craft-model",
            &[
                "use craft_liberty::expr::Expr;",
                "use craft_liberty::{read, Library};",
                "use craft_liberty::{model};",
                "use craft_format::{Span, Spanned};",
                "use craft_format::span::Span;",
            ],
        );
    }

    #[test]
    fn sc_format_paths_are_the_spans_only() {
        each_hits(
            "craft-model",
            &[
                "use craft_format::coverage::Tally;",
                "use craft_format::ReadResult;",
                "use craft_format::{Span, check_len};",
                "use craft_format::codes::IO0002;",
                "let r = craft_format::check_len(b, \"f\");",
            ],
        );
    }

    #[test]
    fn sc_liberty_paths_are_the_reader_and_its_model() {
        each_hits(
            "craft-model",
            &[
                "use craft_liberty::CONSTRUCTS;",
                "use craft_liberty::INVENTORY;",
                "use craft_liberty::scan::Scanner;",
                "use craft_liberty::codes::LIB0001;",
                "use craft_liberty::fuzz::liberty;",
                "use craft_liberty::constructs::find;",
                "use craft_liberty::CellAreaDef;",
            ],
        );
    }

    #[test]
    fn sc_verilog_paths_are_the_reader_and_its_model() {
        each_hits(
            "fc-netlist",
            &[
                "use craft_verilog::scan::Token;",
                "use craft_verilog::CONSTRUCTS;",
                "use craft_verilog::INVENTORY;",
                "use craft_verilog::VLG0001;",
                "use craft_verilog::codes::VLG0001;",
                "use craft_verilog::fuzz::verilog;",
                "use craft_verilog::constructs::CONSTRUCTS;",
                "use craft_verilog::Name;",
            ],
        );
    }

    #[test]
    fn sc_io_is_banned_for_the_group() {
        for krate in ["fc-netlist", "fc-equiv", "craft-model", "craft-model-aig"] {
            for text in [
                "use sc_io::verilog::read;",
                "use sc_io::verilog::model::Netlist;",
                "use sc_io::verilog::load;",
                "let n = sc_io::verilog::read(src);",
                "use sc_io::liberty::read;",
                "use sc_io::lef::read;",
                "use sc_io::testdata::X;",
                "use sc_io::{verilog::read};",
                "use sc_io::*;",
                "use sc_io as io;",
            ] {
                assert_eq!(bans(krate, text).len(), 1, "{krate}: {text}");
            }
            for root_item in [
                "codes", "CODES", "IO0001", "coverage", "fuzz", "num", "Span",
            ] {
                let text = format!("use sc_io::{root_item};");
                assert_eq!(bans(krate, &text).len(), 1, "{krate}: {text}");
            }
        }
        // As a dev-dependency too.
        let t = real();
        for krate in ["fc-netlist", "fc-equiv", "craft-model"] {
            let v = found_one(&t, krate, &["dev:sc-io"]);
            assert_eq!(v.len(), 1, "{krate}: {v:?}");
            assert!(v[0].contains(&format!("{krate} -> sc-io")), "{v:?}");
        }
    }

    #[test]
    fn no_equivalence_crate_names_the_combinational_check() {
        for krate in group_crates(&real()) {
            for text in [
                "use sc_check::patterns::Patterns;",
                "use sc_check::check_comb;",
            ] {
                let v = scan(&krate, "src/a.rs", text);
                assert!(
                    v.iter()
                        .any(|m| m.contains("`sc_check` is not a crate that")),
                    "{krate}: {v:?}"
                );
            }
        }
    }

    #[test]
    fn the_frontend_and_the_bit_ir_have_no_path() {
        for krate in ["fc-equiv", "fc-rtl", "craft-model", "fc-search"] {
            for text in [
                "use craft_frontend::exchange::bundle::SlangOptions;",
                "let o = craft_frontend::knobs::slang_options(v);",
                "use craft_frontend::{rtl::Rtl};",
                "use craft_bit::BitIr;",
                "use craft_bit::verify::verify;",
            ] {
                assert_eq!(bans(krate, text).len(), 1, "{krate}: {text}");
            }
        }
        // The shared home of the request is not the frontend.
        none(
            "fc-rtl",
            &[
                "use craft_slang::{SlangOptions, request};",
                "use sc_frontend_x::X;",
            ],
        );
        // Not in a test either. A direct `craft_bit` is a path hit and a name hit.
        let v = scan("fc-rtl", "tests/a.rs", "use craft_frontend::X;");
        assert!(
            v.iter().any(|s| s.contains("is not an allowed path")),
            "{v:?}"
        );
        let v = scan("fc-search", "src/a.rs", "use craft_bit::BitIr;");
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(
            v.iter()
                .any(|s| s.contains("is not a crate that fc-search may use")),
            "{v:?}"
        );
    }

    #[test]
    fn every_listed_path_of_every_rule_is_accepted() {
        let t = real();
        let iso = equiv(&t);
        assert!(iso.paths.len() >= 8);
        for (krate, rule) in &iso.paths {
            let name = krate.replace('-', "_");
            for entry in &rule.allow {
                let text = format!("use {name}::{entry};\nlet _ = {name}::{entry}::x;\n");
                assert_eq!(bans("craft-model", &text), Vec::<String>::new(), "{text}");
                // The entry is allowed as a prefix and not as a longer name.
                let longer = format!("use {name}::{entry}x;");
                assert_eq!(bans("craft-model", &longer).len(), 1, "{longer}");
                // Its parent is a module import or a glob: a hit.
                if let Some((parent, _)) = entry.rsplit_once("::") {
                    let text = format!("use {name}::{parent};");
                    assert_eq!(bans("craft-model", &text).len(), 1, "{text}");
                    let text = format!("use {name}::{parent}::*;");
                    assert_eq!(bans("craft-model", &text).len(), 1, "{text}");
                }
            }
            // The crate alone, a glob and a rename are hits for every rule.
            for text in [
                format!("use {name};"),
                format!("use {name} as x;"),
                format!("use {name}::*;"),
            ] {
                assert_eq!(bans("craft-model", &text).len(), 1, "{text}");
            }
        }
    }

    #[test]
    fn path_rules_name_workspace_crates_and_paths() {
        let mut t = real();
        t.isolated
            .get_mut("equiv")
            .unwrap_or_else(|| panic!("equiv"))
            .paths
            .get_mut("craft-word")
            .unwrap_or_else(|| panic!("craft-word"))
            .allow
            .push("text::".to_owned());
        let v = found(&t, &[]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("`text::` in [isolated.equiv.paths.craft-word] is not a path"),
            "{v:?}"
        );
        let mut t = real();
        t.isolated
            .get_mut("equiv")
            .unwrap_or_else(|| panic!("equiv"))
            .paths
            .insert(
                "sc-nope".to_owned(),
                PathRule {
                    allow: Vec::new(),
                    why: String::new(),
                },
            );
        let v = found(&t, &[]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("sc-nope in [isolated.equiv] is not a workspace crate"),
            "{v:?}"
        );
    }

    #[test]
    fn sc_db_has_no_path() {
        each_hits(
            "craft-model",
            &[
                "use craft_db::flatten::flatten;",
                "use craft_db::{unflatten, Design};",
                "let x = craft_db::uniquify(d);",
                "use craft_db::Txn;",
                "use craft_db::Db;",
                "use craft_db::Design;",
                "use craft_db::design::Design;",
                "use craft_db::view::NetView;",
                "use craft_db::tables::NetTable;",
                "use craft_db::txn::Txn;",
                "use craft_db::journal::Op;",
                "use craft_db::journal;",
                "use craft_db::unflatten_db;",
                "use craft_db::library::Function;",
                "use craft_db::library;",
                "use craft_db::library::model::{Function, Aig};",
                "use craft_db::*;",
                "use craft_db::Snapshot;",
                "let t: craft_db::Txn<'_>;",
                "let libs = d.libs; let x: craft_db::LibSet;",
            ],
        );
        // Two items of a list are two hits.
        assert_eq!(bans("craft-model", "use craft_db::{Db, Txn};").len(), 2);
        // No group crate has craft-db on its list: the name is refused as well.
        for krate in group_crates(&real()) {
            let v = scan(&krate, "src/a.rs", "use craft_db::Design;");
            assert!(
                v.iter()
                    .any(|m| m.contains("`craft_db` is not a crate that")),
                "{krate}: {v:?}"
            );
        }
    }

    #[test]
    fn sc_sat_paths_are_the_solver_and_the_backend() {
        each_hits(
            "fc-search",
            &[
                "use craft_sat::benchset::Set;",
                "use craft_sat::benchset;",
                "use craft_sat::CODES;",
                "use craft_sat::codes::SAT0001;",
                "use craft_sat::{SatSolver, CODES};",
                "use craft_sat::*;",
            ],
        );
        none(
            "fc-search",
            &[
                "use craft_sat::{SatSolver, Budget, SatResult, Lit, Var, Model};",
                "use craft_sat::solver::SatSolver;",
                "use craft_sat::types::Lit;",
                "use craft_sat::BatSolver;",
                "use craft_sat::batsat_backend::BatSolver;",
                "use craft_sat::{SatSolver, BatSolver};",
                "let s = craft_sat::BatSolver::new();",
            ],
        );
    }

    #[test]
    fn sc_kernel_paths_are_the_jobs_and_the_random_streams() {
        each_hits(
            "fc-search",
            &[
                "use craft_kernel::sort_by;",
                "use craft_kernel::commit::commit_round;",
                "use craft_kernel::philox4x32_10;",
                "use craft_kernel::backend::select_backend;",
                "use craft_kernel::{tree_reduce, GRAIN};",
                "use craft_kernel::Csr;",
                "use craft_kernel::view::View;",
                "use craft_kernel::Ctx;",
                "use craft_kernel::ctx::Ctx;",
                "use craft_kernel::{Job, Env};",
                "use craft_kernel::ctx;",
                "let c = craft_kernel::Ctx::new(db);",
            ],
        );
        none(
            "fc-search",
            &[
                "use craft_kernel::{Job, Progress, TaskKey, guard};",
                "use craft_kernel::job::Job;",
                "use craft_kernel::{Rng};",
                "use craft_kernel::rng::Rng;",
                "let r = craft_kernel::Rng::new(1);",
            ],
        );
    }

    #[test]
    fn a_file_that_does_not_parse_is_a_finding() {
        let v = scan("craft-model", "src/a.rs", "fn {");
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("cannot be parsed, so it cannot be scanned"),
            "{v:?}"
        );
    }

    #[test]
    fn comments_and_strings_are_not_code() {
        // Comments and strings may talk about any crate.
        none(
            "craft-model",
            &[
                "// use craft_word::eval::X; and sc_synth\n/* craft_frontend::x */",
                "let s = \"craft_word::eval, sc_synth::x\";",
                "/// craft_frontend::Rtl\nfn f() {}",
            ],
        );
        let v = scan("craft-model", "src/a.rs", "let s = \"sc_synth\";");
        assert_eq!(v, Vec::<String>::new());
    }

    #[test]
    fn a_comment_inside_a_use_tree_hides_nothing() {
        for text in [
            "use craft_word::{ /* a comment */ eval, text::parse };",
            "use craft_word::{\n    text::parse, // text is fine\n    eval, // this is not\n};",
            "use craft_word /* x */ :: /* y */ eval;",
            "use craft_word::{ text::parse, /* craft_word::text */ eval::X };",
            "use craft_word::{text::parse, /* } */ eval};",
        ] {
            let v = bans("craft-word-model", text);
            assert_eq!(v.len(), 1, "{text}: {v:?}");
            assert!(v[0].contains("`craft_word::eval"), "{text}: {v:?}");
        }
        let v = bans(
            "craft-word-model",
            "use craft_word::{\n    text::parse,\n    eval,\n};",
        );
        assert!(v[0].contains(":3:"), "{v:?}");
    }

    #[test]
    fn macros_and_attribute_arguments_are_read_for_crate_names() {
        // A macro body, a macro call and an attribute argument are token streams.
        for text in [
            "macro_rules! m { () => { craft_word::eval::X } }",
            "macro_rules! m { ($e:expr) => { $e + craft_word::eval::X::new() } }",
            "macro_rules! m { () => { { { craft_word::verify(&ir) } } } }",
            "foo!(craft_word::eval::X);",
            "foo![a, craft_word::Evaluator::new(), b];",
            "foo! { craft_word::eval_comb(x) }",
            "let _ = vec![craft_word::seqname::bit_names()];",
            "#[derive(Debug)] #[foo(craft_word::eval::X)] struct S;",
            "#[cfg_attr(unix, foo(craft_word::eval::X))] struct S;",
            "println!(\"{}\", craft_word::bit_names(n, 1));",
            "foo!(use craft_word::eval::X;);",
            "foo!(use craft_word::{text, eval};);",
        ] {
            let v = bans("craft-word-model", text);
            assert!(!v.is_empty(), "{text}");
            assert!(v.iter().all(|m| m.contains("`craft_word")), "{text}: {v:?}");
        }
        // The listed paths pass in a macro too.
        none(
            "craft-word-model",
            &[
                "macro_rules! m { () => { craft_word::text::parse(\"x\") } }",
                "foo!(craft_word::WordIr::default(), craft_word::codes::WRD0104);",
                "assert_eq!(f(), craft_word::OpKind::Add);",
            ],
        );
        // A denied or unlisted crate in a macro body is a name finding.
        for text in [
            "macro_rules! m { () => { sc_synth::f() } }",
            "foo!(craft_frontend::Rtl);",
            "#[foo(sc_timing::X)] struct S;",
        ] {
            let v = scan("craft-model", "src/a.rs", text);
            assert!(
                v.iter()
                    .any(|m| m.contains("is not a crate that craft-model may use")),
                "{text}: {v:?}"
            );
        }
        // A form the scan cannot read as a path fails closed for a crate with a path rule.
        for text in [
            "foo!(craft_word . x);",
            "foo!(craft_word);",
            "foo!(a + craft_word);",
            "foo!(craft_word as w);",
        ] {
            assert_eq!(bans("craft-word-model", text).len(), 1, "{text}");
        }
        // And for a crate that is banned.
        assert_eq!(bans("fc-rtl", "foo!(craft_frontend, 1);").len(), 1);
    }

    #[test]
    fn include_in_any_delimiter_is_checked() {
        let outside = "\"../../other/x.rs\"";
        for name in [
            "include",
            "include_str",
            "include_bytes",
            "std::include",
            "core::include_str",
        ] {
            for (open, close) in [("(", ");"), ("[", "];"), ("{", "}")] {
                let text = format!("{name}!{open}{outside}{close}");
                let v = scan("craft-model", "src/a.rs", &text);
                assert_eq!(v.len(), 1, "{text}: {v:?}");
                assert!(v[0].contains("which leaves the crate"), "{text}: {v:?}");
                let inside = format!("{name}!{open}\"gen.rs\"{close}");
                assert_eq!(
                    scan("craft-model", "src/a.rs", &inside),
                    Vec::<String>::new()
                );
            }
        }
        // Not a plain literal: a computed path, an absolute path, an empty argument.
        for text in [
            "include!(concat!(env!(\"OUT_DIR\"), \"/x.rs\"));",
            "include![concat!(\"a\", \"b\")];",
            "include!{some_macro!()}",
            "include_str!(PATH);",
            "include_bytes!();",
            "include_str!(\"/etc/passwd\");",
        ] {
            assert_eq!(scan("craft-model", "src/a.rs", text).len(), 1, "{text}");
        }
        // In an item position and in an expression.
        assert_eq!(
            scan(
                "craft-model",
                "src/a.rs",
                "const S: &str = include_str!(\"../../x\");"
            )
            .len(),
            1
        );
        assert_eq!(
            scan(
                "craft-model",
                "src/a.rs",
                "mod m { include!(\"../../../x.rs\"); }"
            )
            .len(),
            1
        );
    }

    #[test]
    fn path_attribute_is_checked_also_under_cfg_attr() {
        for text in [
            "#[path = \"../../x.rs\"]\nmod x;",
            "#[path = \"/abs/x.rs\"] mod x;",
            "#[cfg_attr(unix, path = \"../../x.rs\")]\nmod x;",
            "#[cfg_attr(all(unix, not(windows)), path = \"../../x.rs\")] mod x;",
            "#[cfg_attr(a, cfg_attr(b, path = \"../../x.rs\"))] mod x;",
            "#[cfg_attr(a, derive(Debug), path = \"../../x.rs\")] mod x;",
            "#[cfg_attr(a, path = \"ok.rs\", path = \"../../x.rs\")] mod x;",
        ] {
            let v = scan("craft-model", "src/a.rs", text);
            assert_eq!(v.len(), 1, "{text}: {v:?}");
            assert!(v[0].contains("which leaves the crate"), "{text}: {v:?}");
        }
        for text in [
            "#[path = concat!(\"a\", \"b\")] mod x;",
            "#[cfg_attr(unix, path = PATH)] mod x;",
        ] {
            let v = scan("craft-model", "src/a.rs", text);
            assert_eq!(v.len(), 1, "{text}: {v:?}");
        }
        for text in [
            "#[path = \"sub/x.rs\"] mod x;",
            "#[cfg_attr(unix, path = \"sub/x.rs\")] mod x;",
            "#[cfg_attr(unix, derive(Debug))] struct S;",
            "#[cfg(unix)] mod x {}",
        ] {
            assert_eq!(
                scan("craft-model", "src/a.rs", text),
                Vec::<String>::new(),
                "{text}"
            );
        }
        // A cfg_attr that does not read fails closed.
        let v = scan(
            "craft-model",
            "src/a.rs",
            "#[cfg_attr(unix path = 1)] mod x;",
        );
        assert!(!v.is_empty(), "{v:?}");
    }

    #[test]
    fn source_scan_refuses_paths_out_of_the_crate() {
        for text in [
            "include!(\"../../other/x.rs\");",
            "const S: &str = include_str!(\"../../Cargo.toml\");",
            "#[path = \"../../x.rs\"]\nmod x;",
            "include!(concat!(env!(\"OUT_DIR\"), \"/x.rs\"));",
            "include_bytes!(\"/etc/passwd\");",
        ] {
            assert_eq!(scan("craft-model", "src/a.rs", text).len(), 1, "{text}");
        }
        // Inside the crate, also with a `..` that stays in.
        for text in [
            "include!(\"gen.rs\");",
            "include_str!(\"../data/x.tsv\");",
            "#[path = \"sub/x.rs\"]\nmod x;",
        ] {
            assert_eq!(scan("craft-model", "src/a.rs", text), Vec::<String>::new());
        }
        // From the crate root one `..` is already out.
        assert_eq!(
            scan("craft-model", "build.rs", "include!(\"../x.rs\");").len(),
            1
        );
        assert_eq!(
            scan(
                "craft-model",
                "src/deep/a.rs",
                "include!(\"../../../x.rs\");"
            )
            .len(),
            1
        );
        assert_eq!(
            scan("craft-model", "src/deep/a.rs", "include!(\"../x.rs\");").len(),
            0
        );
    }

    #[test]
    fn source_scan_accepts_allowed_paths() {
        let text = "use craft_api::diag::Code;\nuse craft_core::x;\nuse craft_liberty::expr::Expr;\n\
                    use craft_aiger::Aig;\nuse craft_model_aig::Aig;\nuse fc_equiv::run;\n";
        assert_eq!(scan("craft-model", "src/a.rs", text), Vec::<String>::new());
        let text = "use craft_word::text::parse;\nuse craft_word::{WordIr, OpKind};\n";
        assert_eq!(
            scan("craft-word-model", "src/a.rs", text),
            Vec::<String>::new()
        );
        let text =
            "use craft_sat::{SatSolver, BatSolver, Budget};\nuse craft_kernel::{Job, Rng};\n";
        assert_eq!(scan("fc-search", "src/a.rs", text), Vec::<String>::new());
        let text = "use craft_slang::{request, SlangOptions};\nuse craft_worker::Request;\n";
        assert_eq!(scan("fc-rtl", "src/a.rs", text), Vec::<String>::new());
    }

    // ---- the files of the packages ----

    /// A workspace of three packages: two of the group and one that is not. The group
    /// packages live in folders that do not carry their names.
    fn files_world(dir: &Path) -> Metadata {
        let package = |id: &str, name: &str, folder: &str| Package {
            id: id.to_owned(),
            name: name.to_owned(),
            manifest_path: dir.join(folder).join("Cargo.toml").display().to_string(),
            ..Package::default()
        };
        Metadata {
            packages: vec![
                package("a", "craft-model", "weird/folder"),
                package("b", "craft-word-model", "crates/w"),
                package("c", "sc-synth", "crates/sc-synth"),
            ],
            workspace_members: vec!["a".to_owned(), "b".to_owned(), "c".to_owned()],
        }
    }

    fn write(dir: &Path, rel: &str, text: &str) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, text).expect("write");
    }

    fn files_scan(dir: &Path) -> Vec<String> {
        files_scan_with(dir, |_| {})
    }

    fn files_scan_with(dir: &Path, tweak: impl FnOnce(&mut Metadata)) -> Vec<String> {
        let t = real();
        let mut meta = files_world(dir);
        // The names of the real table, so that the crates are known.
        for name in t.layers.keys() {
            let id = format!("id-{name}");
            if meta.packages.iter().all(|p| &p.name != name) {
                meta.packages.push(Package {
                    id: id.clone(),
                    name: name.clone(),
                    manifest_path: dir
                        .join("other")
                        .join(name)
                        .join("Cargo.toml")
                        .display()
                        .to_string(),
                    ..Package::default()
                });
                meta.workspace_members.push(id);
            }
        }
        for p in &meta.packages {
            if let Some(parent) = Path::new(&p.manifest_path).parent() {
                std::fs::create_dir_all(parent).expect("mkdir");
            }
        }
        tweak(&mut meta);
        scan_packages(dir, &t, &meta)
    }

    #[test]
    fn the_group_packages_come_from_the_metadata_not_from_folder_names() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let d = dir.path();
        // The package craft-model lives in `weird/folder`.
        write(d, "weird/folder/src/lib.rs", "use sc_synth::X;\n");
        write(d, "weird/folder/build.rs", "use sc_synth::Y;\n");
        write(d, "weird/folder/tests/t.rs", "use sc_synth::Z;\n");
        write(d, "weird/folder/benches/b.rs", "use sc_synth::U;\n");
        write(d, "weird/folder/examples/e.rs", "use sc_synth::V;\n");
        // Every Rust file under the directory, not only the usual folders.
        write(d, "weird/folder/gen/deep/x.rs", "use sc_synth::W;\n");
        // A folder that only looks like a group crate is no group package.
        write(d, "crates/fc-equiv-fake/src/lib.rs", "use sc_synth::X;\n");
        // A `target` directly under the crate directory is a finding and is not read.
        write(
            d,
            "weird/folder/target/debug/build/x.rs",
            "use sc_synth::X;\n",
        );
        write(d, "weird/folder/src/target/x.rs", "use sc_synth::T;\n");
        // The package that is not in the group is not scanned.
        write(d, "crates/sc-synth/src/lib.rs", "use sc_timing::X;\n");
        let v = files_scan(d);
        let files: Vec<&str> = v
            .iter()
            .map(|m| m.split(':').next().unwrap_or(""))
            .collect();
        assert_eq!(
            files,
            [
                "weird/folder/benches/b.rs",
                "weird/folder/build.rs",
                "weird/folder/examples/e.rs",
                "weird/folder/gen/deep/x.rs",
                "weird/folder/src/lib.rs",
                "weird/folder/src/target/x.rs",
                "weird/folder/target",
                "weird/folder/tests/t.rs",
            ],
            "{v:?}"
        );
        assert!(
            v.iter().all(
                |m| m.contains("`sc_synth` is not a crate that craft-model may use")
                    || m.contains("a directory named `target` in a group crate")
            ),
            "{v:?}"
        );
    }

    #[test]
    fn a_file_pulled_in_from_outside_the_crate_directory_is_a_finding() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let d = dir.path();
        // The file outside is clean; the finding is that the crate reaches it.
        write(d, "shared/x.rs", "pub fn f() {}\n");
        write(
            d,
            "weird/folder/src/lib.rs",
            "#[path = \"../../../shared/x.rs\"]\nmod x;\n",
        );
        write(
            d,
            "crates/w/src/lib.rs",
            "include!(\"../../../shared/x.rs\");\n",
        );
        let v = files_scan(d);
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(
            v.iter().all(|m| m.contains("which leaves the crate")),
            "{v:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_is_refused() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let d = dir.path();
        write(d, "outside/x.rs", "use sc_synth::X;\n");
        write(d, "weird/folder/src/lib.rs", "// fine\n");
        std::os::unix::fs::symlink(d.join("outside"), d.join("weird/folder/src/link"))
            .expect("symlink");
        std::os::unix::fs::symlink(d.join("outside/x.rs"), d.join("weird/folder/src/y.rs"))
            .expect("symlink");
        let v = files_scan(d);
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(v.iter().all(|m| m.contains("is a symbolic link")), "{v:?}");
    }

    #[test]
    fn a_group_package_without_a_manifest_directory_is_a_finding() {
        let t = real();
        let meta = Metadata {
            packages: vec![Package {
                id: "a".to_owned(),
                name: "craft-model".to_owned(),
                ..Package::default()
            }],
            workspace_members: vec!["a".to_owned()],
        };
        let v = scan_packages(Path::new("/w"), &t, &meta);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("has no manifest directory to scan"), "{v:?}");
    }

    // ---- the rounds of review: tokens kept raw, includes, targets, externals ----

    #[test]
    fn syntax_that_syn_keeps_as_raw_tokens_is_read() {
        // `use {::a::b}` and a `safe fn` in an `unsafe extern` block are `Verbatim` in syn.
        // Eight texts for the seven kinds of node that syn keeps raw (an item twice).
        let mut missed = Vec::new();
        for text in [
            "use {::craft_word::eval::X};",
            "static S: craft_word::eval::X;",
            "unsafe extern \"C\" { pub safe fn f(x: craft_word::eval::Evaluator); }",
            "trait T { default fn f(x: craft_word::eval::X); }",
            "struct S; impl S { type A: craft_word::eval::X = u8; }",
            "let _ = become craft_word::eval::f();",
            "let box craft_word::eval::Y = 2;",
            "fn f(x: dyn* craft_word::eval::T) {}",
        ] {
            let v = bans("craft-word-model", text);
            if v.len() != 1 || !v[0].contains("`craft_word::eval") {
                missed.push(format!("{text}: {v:?}"));
            }
        }
        assert_eq!(
            missed,
            Vec::<String>::new(),
            "raw token forms that are not read"
        );
        // The listed paths pass in raw tokens too.
        none(
            "craft-word-model",
            &["unsafe extern \"C\" { pub safe fn f(x: craft_word::OpId); }"],
        );
    }

    #[test]
    fn a_renamed_include_macro_is_a_hit() {
        for text in [
            "use std::include as grab;",
            "use std::{include_str as s};",
            "use core::include_bytes;",
            "foo!(use std::include as grab;);",
            "foo!(include);",
        ] {
            let v = scan("craft-model", "src/a.rs", text);
            assert_eq!(v.len(), 1, "{text}: {v:?}");
            assert!(
                v[0].contains("`use` of `include") || v[0].contains("is named without a call"),
                "{text}: {v:?}"
            );
        }
    }

    #[test]
    fn include_and_path_in_a_macro_call_need_a_literal_inside_the_crate() {
        for text in [
            "foo!(include!(concat!(\"a\", \"b\")));",
            "foo!(#[path = PATH] mod x;);",
            "foo!(#[path = concat!(\"a\", \"b\")] mod x;);",
            "foo!(path = PATH);",
        ] {
            let v = scan("craft-model", "src/a.rs", text);
            assert!(!v.is_empty(), "{text}");
            assert!(
                v.iter().all(|m| m.contains("has no plain string literal")),
                "{text}: {v:?}"
            );
        }
        for text in [
            "foo!(include!(\"../../x.rs\"));",
            "foo!(#[path = \"../../x.rs\"] mod x;);",
            "foo!(#![path = \"/abs/x.rs\"]);",
            "foo!(path = \"../../x.rs\");",
        ] {
            let v = scan("craft-model", "src/a.rs", text);
            assert_eq!(v.len(), 1, "{text}: {v:?}");
            assert!(v[0].contains("which leaves the crate"), "{text}: {v:?}");
        }
        for text in [
            "foo!(include!(\"gen.rs\"));",
            "foo!(#[path = \"sub/x.rs\"] mod x;);",
            "#[derive(Debug)] struct path;",
        ] {
            assert_eq!(
                scan("craft-model", "src/a.rs", text),
                Vec::<String>::new(),
                "{text}"
            );
        }
    }

    #[test]
    fn include_and_path_in_a_macro_rules_body_or_an_inline_module_are_hits() {
        for text in [
            "macro_rules! m { () => { include!(\"gen.rs\") } }",
            "macro_rules! m { () => { include_str!(\"gen.txt\") } }",
            "macro_rules! m { ($p:expr) => { include!($p) } }",
            "macro_rules! m { () => { #[path = \"sub/x.rs\"] mod x; } }",
            "macro_rules! m { () => { path = \"sub/x.rs\" } }",
        ] {
            let v = scan("craft-model", "src/a.rs", text);
            assert!(!v.is_empty(), "{text}");
            assert!(
                v.iter().all(|m| m.contains("inside a `macro_rules!` body")),
                "{text}: {v:?}"
            );
        }
        for text in [
            "mod m { #[path = \"x.rs\"] mod x; }",
            "mod m { mod n { #[cfg_attr(unix, path = \"x.rs\")] mod x; } }",
        ] {
            let v = scan("craft-model", "src/a.rs", text);
            assert_eq!(v.len(), 1, "{text}: {v:?}");
            assert!(v[0].contains("inside an inline module"), "{text}: {v:?}");
        }
        // Outside the module again, and a module in its own file, the path is read as before.
        assert_eq!(
            scan(
                "craft-model",
                "src/a.rs",
                "mod m { fn f() {} } #[path = \"sub/x.rs\"] mod x; mod y;"
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn raw_identifiers_do_not_hide_include_and_path() {
        for text in [
            "r#include!(\"../../x.rs\");",
            "std::r#include_str!(\"../../x\");",
            "#[r#path = \"../../x.rs\"] mod x;",
            "#[cfg_attr(unix, r#path = \"../../x.rs\")] mod x;",
            "#[r#cfg_attr(unix, path = \"../../x.rs\")] mod x;",
            "foo!(r#include!(\"../../x.rs\"));",
        ] {
            let v = scan("craft-model", "src/a.rs", text);
            assert_eq!(v.len(), 1, "{text}: {v:?}");
            assert!(v[0].contains("which leaves the crate"), "{text}: {v:?}");
        }
    }

    #[test]
    fn a_metavariable_in_a_use_item_or_an_attribute_is_a_hit() {
        for (text, want) in [
            (
                "macro_rules! m { ($p:path) => { use $p; } }",
                "in a `use` or `extern crate`",
            ),
            (
                "macro_rules! m { ($i:ident) => { use a::{$i}; } }",
                "in a `use` or `extern crate`",
            ),
            (
                "macro_rules! m { ($i:ident) => { extern crate $i; } }",
                "in a `use` or `extern crate`",
            ),
            (
                "macro_rules! m { ($i:ident) => { pub use $crate::x::$i; } }",
                "in a `use` or `extern crate`",
            ),
            (
                "macro_rules! m { ($i:ident) => { $crate::$i::f() } }",
                "next to `::`",
            ),
            (
                "macro_rules! m { ($a:meta) => { #[$a] fn f() {} } }",
                "in an attribute",
            ),
            (
                "macro_rules! m { ($k:ident, $v:expr) => { #[$k = $v] fn f() {} } }",
                "in an attribute",
            ),
            (
                "macro_rules! m { ($m:meta) => {} }",
                "`:meta` macro fragment",
            ),
        ] {
            let v = scan("craft-model", "src/a.rs", text);
            assert!(v.iter().any(|m| m.contains(want)), "{text}: {v:?}");
        }
        for text in [
            "macro_rules! m { () => { use $crate::x::y; } }",
            "macro_rules! m { ($e:expr) => { #[test] fn f() { let _ = $e; } } }",
            "macro_rules! m { ($e:expr) => { use a::b; let _ = $e; } }",
        ] {
            assert_eq!(
                scan("craft-model", "src/a.rs", text),
                Vec::<String>::new(),
                "{text}"
            );
        }
    }

    #[test]
    fn a_pub_use_of_an_outside_crate_in_a_macro_body_is_a_hit() {
        for text in [
            "macro_rules! m { () => { pub use craft_word::OpId; } }",
            "foo!(pub use craft_word::{OpId, OpKind};);",
            "foo!(pub(in ::elsewhere) use craft_word::OpId;);",
        ] {
            let v = scan("craft-word-model", "src/a.rs", text);
            assert!(
                v.iter()
                    .any(|m| m.contains("is re-exported out of craft-word-model")),
                "{text}: {v:?}"
            );
        }
        for text in [
            "macro_rules! m { () => { use craft_word::OpId; } }",
            "foo!(pub(crate) use craft_word::OpId;);",
            "foo!(pub use craft_model::Model;);",
            "foo!(pub struct S; use craft_word::OpId;);",
        ] {
            let v = scan("craft-word-model", "src/a.rs", text);
            assert!(
                v.iter().all(|m| !m.contains("is re-exported")),
                "{text}: {v:?}"
            );
        }
    }

    #[test]
    fn a_macro_metavariable_next_to_colons_is_a_hit() {
        for text in [
            "macro_rules! pick { ($c:ident, $m:ident) => { $c::$m::eval::Evaluator } }",
            "macro_rules! pick { ($m:ident) => { craft_word::text::$m::X } }",
            "macro_rules! pick { ($m:ident) => { ::$m::text::X } }",
            "macro_rules! pick { ($($s:ident)::*) => { $($s)::* } }",
            "macro_rules! pick { ($c:ident) => { $c::text::X } }",
        ] {
            let v = scan("craft-model", "src/a.rs", text);
            assert!(
                v.iter().any(|m| m.contains("metavariable is next to `::`")),
                "{text}: {v:?}"
            );
        }
        for text in [
            "macro_rules! m { ($e:expr) => { $e + 1 } }",
            "macro_rules! m { ($t:ty) => { $crate::f::<$t>() } }",
            "macro_rules! m { ($($x:expr),*) => { f($($x),*) } }",
        ] {
            assert_eq!(
                scan("craft-model", "src/a.rs", text),
                Vec::<String>::new(),
                "{text}"
            );
        }
    }

    #[test]
    fn pulled_in_files_must_exist_and_are_scanned_whatever_their_extension() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let d = dir.path();
        write(
            d,
            "weird/folder/src/lib.rs",
            "include!(\"gen.inc\");\n#[path = \"note.txt\"]\nmod note;\n",
        );
        write(d, "weird/folder/src/gen.inc", "use sc_synth::X;\n");
        write(d, "weird/folder/src/note.txt", "use sc_timing::Y;\n");
        let v = files_scan(d);
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(
            v.iter()
                .any(|m| m.starts_with("weird/folder/src/gen.inc:1:")
                    && m.contains("`sc_synth` is not a crate")),
            "{v:?}"
        );
        assert!(
            v.iter()
                .any(|m| m.starts_with("weird/folder/src/note.txt:1:")
                    && m.contains("`sc_timing` is not a crate")),
            "{v:?}"
        );
        // A missing target, a directory and a symbolic link are findings; the scan of a file
        // that includes itself ends.
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let d = dir.path();
        write(
            d,
            "weird/folder/src/lib.rs",
            "include!(\"missing.inc\");\n#[path = \"sub\"]\nmod sub;\ninclude!(\"link.inc\");\ninclude!(\"lib.rs\");\n",
        );
        write(d, "weird/folder/src/sub/keep", "x\n");
        write(d, "weird/folder/src/real.inc", "fn f() {}\n");
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            d.join("weird/folder/src/real.inc"),
            d.join("weird/folder/src/link.inc"),
        )
        .expect("symlink");
        let v = files_scan(d);
        assert!(
            v.iter()
                .any(|m| m.contains("`include!` names `missing.inc`")
                    && m.contains("cannot be read")),
            "{v:?}"
        );
        assert!(
            v.iter()
                .any(|m| m.contains("`#[path]` names `sub`") && m.contains("not a regular file")),
            "{v:?}"
        );
        #[cfg(unix)]
        assert!(
            v.iter()
                .any(|m| m.contains("names `link.inc`") && m.contains("is a symbolic link")),
            "{v:?}"
        );
    }

    #[test]
    fn the_source_of_a_cargo_target_is_scanned_like_a_pulled_in_file() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let d = dir.path();
        write(d, "weird/folder/src/lib.rs", "// fine\n");
        // Not a `.rs` file and not under a folder the walk reads as source.
        write(d, "weird/folder/entry.txt", "use sc_synth::X;\n");
        let src = d.join("weird/folder/entry.txt").display().to_string();
        let v = files_scan_with(d, |meta| {
            meta.packages[0].targets.push(Target {
                name: "craft_model".to_owned(),
                kind: vec!["lib".to_owned()],
                src_path: src,
            });
        });
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].starts_with("weird/folder/entry.txt:1:")
                && v[0].contains("`sc_synth` is not a crate"),
            "{v:?}"
        );
    }

    #[test]
    fn a_library_named_unlike_its_package_is_refused_on_any_member() {
        let pkg = |name: &str, lib: &str| Package {
            id: name.to_owned(),
            name: name.to_owned(),
            targets: vec![target(lib, "lib", "/w/x/src/lib.rs")],
            ..Package::default()
        };
        let meta = Metadata {
            packages: vec![pkg("sc-synth", "sc_synth"), pkg("sc-timing", "other_name")],
            workspace_members: vec!["sc-synth".to_owned(), "sc-timing".to_owned()],
        };
        let v = library_names(&meta);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].starts_with("sc-timing: the library target is named other_name"),
            "{v:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_that_cannot_be_read_is_a_finding() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let d = dir.path();
        write(d, "weird/folder/src/lib.rs", "// fine\n");
        write(d, "weird/folder/locked/x.rs", "use sc_synth::X;\n");
        let locked = d.join("weird/folder/locked");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        let readable = std::fs::read_dir(&locked).is_ok();
        let v = files_scan(d);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        if readable {
            eprintln!("skipped: this user reads a directory without permission (root)");
            return;
        }
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].starts_with("weird/folder/locked: cannot be read:"),
            "{v:?}"
        );
    }

    fn target(name: &str, kind: &str, src: &str) -> Target {
        Target {
            name: name.to_owned(),
            kind: vec![kind.to_owned()],
            src_path: src.to_owned(),
        }
    }

    fn with_targets(name: &str, targets: Vec<Target>) -> Vec<String> {
        let t = real();
        let pkg = Package {
            name: name.to_owned(),
            targets,
            ..Package::default()
        };
        target_violations(equiv(&t), &pkg, Path::new("/w/crates/x"))
    }

    #[test]
    fn cargo_targets_stay_inside_the_package_and_are_named_after_it() {
        assert_eq!(
            with_targets(
                "craft-word-model",
                vec![
                    target("craft_word_model", "lib", "/w/crates/x/src/lib.rs"),
                    target("t", "test", "/w/crates/x/tests/t.rs"),
                ]
            ),
            Vec::<String>::new()
        );
        let v = with_targets(
            "craft-word-model",
            vec![target(
                "craft_word_model",
                "lib",
                "/w/crates/x/../y/src/lib.rs",
            )],
        );
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("outside the package directory"), "{v:?}");
        let v = with_targets(
            "craft-word-model",
            vec![target("craft_word", "lib", "/w/crates/x/src/lib.rs")],
        );
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("library target is named craft_word"), "{v:?}");
        // A bin or test may carry any name.
        assert_eq!(
            with_targets(
                "craft-word-model",
                vec![target("craft_word", "bin", "/w/crates/x/src/main.rs")]
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn build_scripts_and_proc_macros_are_refused_unless_listed() {
        for (kind, what) in [
            ("custom-build", "build script"),
            ("proc-macro", "proc-macro"),
        ] {
            let name = if kind == "proc-macro" {
                "craft_model"
            } else {
                "build_script_build"
            };
            let v = with_targets(
                "craft-model",
                vec![target(name, kind, "/w/crates/x/build.rs")],
            );
            assert_eq!(v.len(), 1, "{v:?}");
            assert!(v[0].contains(&format!("is a {what}")), "{v:?}");
        }
        let mut t = real();
        t.isolated
            .get_mut("equiv")
            .expect("equiv")
            .build_allow
            .push("craft-model".to_owned());
        let pkg = Package {
            name: "craft-model".to_owned(),
            targets: vec![target(
                "build_script_build",
                "custom-build",
                "/w/crates/x/build.rs",
            )],
            ..Package::default()
        };
        assert_eq!(
            target_violations(equiv(&t), &pkg, Path::new("/w/crates/x")),
            Vec::<String>::new()
        );
    }

    /// The dependencies a group crate has today, as the world builds them.
    fn exact_externals() -> Vec<(String, Vec<String>)> {
        vec![
            one("fc-equiv", &["blake3", "serde_json", "tempfile"]),
            one(
                "craft-model-aig",
                &["flussab", "flussab-aiger", "vcd", "serde_json"],
            ),
            one("fc-rtl", &["serde", "serde_json"]),
            one("fc-cert", &["rustc-hash", "serde_json", "tempfile"]),
        ]
    }

    #[test]
    fn external_dependencies_of_the_group_are_default_deny() {
        let t = real();
        assert_eq!(
            external_violations(&t, &world(&t, &exact_externals())),
            Vec::<String>::new()
        );
        for (krate, kind) in [
            ("craft-model", ""),
            ("craft-word-model", "dev:"),
            ("craft-model-aig", "build:"),
            ("fc-equiv", ""),
            ("fc-rtl", ""),
        ] {
            let mut extra = exact_externals();
            extra.retain(|(n, _)| n != krate);
            let mut deps = exact_externals()
                .into_iter()
                .find(|(n, _)| n == krate)
                .map_or_else(Vec::new, |(_, d)| d);
            deps.push(format!("{kind}paste"));
            extra.push((krate.to_owned(), deps));
            let v = external_violations(&t, &world(&t, &extra));
            assert_eq!(v.len(), 1, "{krate}: {v:?}");
            assert!(
                v[0].contains(&format!("{krate} depends on the external crate paste")),
                "{v:?}"
            );
        }
        // A listed crate the package lacks is reported.
        let v = external_violations(&t, &world(&t, &[]));
        assert_eq!(v.len(), 12, "{v:?}");
        assert!(
            v.iter().all(|m| m.contains("does not depend on it")),
            "{v:?}"
        );
    }

    /// The world where every crate outside the group has the workspace dependencies of its
    /// `shared` list and the external crates of `externals`.
    fn shared_world(t: &Table, externals: &[(String, Vec<String>)]) -> Metadata {
        let extra: Vec<(String, Vec<String>)> = equiv(t)
            .shared
            .iter()
            .map(|(name, deps)| {
                let mut all = deps.clone();
                if let Some((_, ext)) = externals.iter().find(|(n, _)| n == name) {
                    all.extend(ext.iter().cloned());
                }
                (name.clone(), all)
            })
            .collect();
        world(t, &extra)
    }

    #[test]
    fn shared_external_crates_are_default_deny() {
        let t = real();
        let exact: Vec<(String, Vec<String>)> = equiv(&t)
            .shared_external
            .iter()
            .map(|(k, l)| (k.clone(), l.clone()))
            .collect();
        assert!(
            exact
                .iter()
                .any(|(k, l)| k == "craft-format" && l == &["serde_json"]),
            "craft-format is on the list"
        );
        assert_eq!(
            shared_external_violations(&t, &shared_world(&t, &exact)),
            Vec::<String>::new()
        );
        // A crate that gains an external crate not on its list.
        for (krate, kind) in [
            ("craft-format", ""),
            ("craft-liberty", "build:"),
            ("craft-kernel", ""),
        ] {
            let mut ext = exact.clone();
            ext.retain(|(n, _)| n != krate);
            let mut list = exact
                .iter()
                .find(|(n, _)| n == krate)
                .map_or_else(Vec::new, |(_, l)| l.clone());
            list.push(format!("{kind}paste"));
            ext.push((krate.to_owned(), list));
            let v = shared_external_violations(&t, &shared_world(&t, &ext));
            assert_eq!(v.len(), 1, "{krate}: {v:?}");
            assert!(
                v[0].contains(&format!("{krate} depends on the external crate paste")),
                "{v:?}"
            );
        }
        // A dev-dependency is not an edge the group reaches.
        let mut ext = exact.clone();
        ext.retain(|(n, _)| n != "craft-format");
        ext.push((
            "craft-format".to_owned(),
            vec!["serde_json".into(), "dev:paste".into()],
        ));
        assert_eq!(
            shared_external_violations(&t, &shared_world(&t, &ext)),
            Vec::<String>::new()
        );
        // A key of `shared-external` that is not a key of `shared`.
        let mut t2 = real();
        t2.isolated
            .get_mut("equiv")
            .unwrap_or_else(|| panic!("equiv"))
            .shared
            .remove("craft-format");
        let v = shared_external_violations(&t2, &shared_world(&t, &exact));
        assert!(
            v.iter()
                .any(|m| m
                    .contains("craft-format in [isolated.equiv.shared-external] is not a key of")),
            "{v:?}"
        );
        // A listed crate that the package lacks is reported.
        let v = shared_external_violations(&t, &shared_world(&t, &[]));
        let listed: usize = equiv(&t).shared_external.values().map(Vec::len).sum();
        assert_eq!(v.len(), listed, "{v:?}");
        assert!(
            v.iter().all(|m| m.contains("does not depend on it")),
            "{v:?}"
        );
    }

    #[test]
    fn a_pub_use_of_a_crate_outside_the_group_is_a_hit() {
        for text in [
            "pub use craft_word::OpId;",
            "pub use craft_api::Diagnostic;",
            "pub use craft_word::{OpId, OpKind};",
            "pub(in ::elsewhere) use craft_word::OpId;",
        ] {
            let v = scan("craft-word-model", "src/a.rs", text);
            assert!(
                v.iter()
                    .any(|m| m.contains("is re-exported out of craft-word-model")),
                "{text}: {v:?}"
            );
        }
        for text in [
            "use craft_word::OpId;",
            "pub(crate) use craft_word::OpId;",
            "pub(super) use craft_word::OpId;",
            "pub(in crate::a) use craft_word::OpId;",
            "pub use craft_model::Model;",
            "pub use std::collections::BTreeMap;",
        ] {
            let v = scan("craft-word-model", "src/a.rs", text);
            assert!(
                v.iter().all(|m| !m.contains("is re-exported")),
                "{text}: {v:?}"
            );
        }
    }

    #[test]
    fn the_source_scan_of_a_fixture_group_follows_its_members() {
        let t = fixture_group();
        let m = meta(&[
            ("fc-a", &[]),
            ("craft-b", &["craft-api"]),
            ("craft-api", &[]),
            ("sc-io", &[]),
        ]);
        let members: Vec<&Package> = m.packages.iter().collect();
        let idents: BTreeMap<String, String> = members
            .iter()
            .map(|p| (p.name.replace('-', "_"), p.name.clone()))
            .collect();
        let iso = &t.isolated["g"];
        let run = |krate: &str, text: &str| {
            let scope = scan::Scope::new(iso, krate, &idents);
            let wrapped = format!("fn wrapped() {{ {text}\n}}");
            scan::scan_rust(&scope, Path::new("src/a.rs"), "src/a.rs", &wrapped)
        };
        // A crate off the allow list, and a re-export out of the group.
        let v = run("craft-b", "use sc_io::Foo;");
        assert!(
            v.iter()
                .any(|s| s.contains("`sc_io` is not a crate that craft-b may use")),
            "{v:?}"
        );
        let v = run("craft-b", "pub use craft_api::Diagnostic;");
        assert!(
            v.iter()
                .any(|s| s.contains("is re-exported out of craft-b")),
            "{v:?}"
        );
        // A member of the group is usable although its name shares no prefix.
        let v = run("craft-b", "use fc_a::X;");
        assert!(v.iter().all(|s| !s.contains("may use")), "{v:?}");
        // A closed member names nothing else.
        let v = run("fc-a", "use craft_api::X;");
        assert!(v.iter().any(|s| s.contains("fc-a may use")), "{v:?}");
    }

    // ---- the lists in the docs ----

    fn ticks(items: &[String]) -> String {
        items
            .iter()
            .map(|i| format!("`{i}`"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn read_repo(rel: &str) -> String {
        let path = crate::xtask_dir().join("..").join(rel);
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    /// The design page and the AGENTS.md of each crate state the lists of `layers.toml`
    /// exactly: a change of a list without the docs fails here.
    #[test]
    fn docs_state_the_lists_of_the_table() {
        let t = real();
        let iso = equiv(&t);
        let page = read_repo("docs/site/src/content/docs/design/equivalence-check/index.md");
        for (krate, list) in &iso.allow {
            let row = format!("| `{krate}` | {} |", ticks(list));
            assert!(page.contains(&row), "the design page lacks {row}");
            let agents = read_repo(&format!("crates/{krate}/AGENTS.md"));
            let line = format!("Outside the group it may use: {}.", ticks(list));
            assert!(agents.contains(&line), "{krate}/AGENTS.md lacks: {line}");
        }
        for (krate, list) in &iso.closed {
            let row = format!("| `{krate}` | {} |", ticks(list));
            assert!(page.contains(&row), "the design page lacks {row}");
            let agents = read_repo(&format!("crates/{krate}/AGENTS.md"));
            let line = format!("uses no workspace crate but {},", ticks(list));
            assert!(agents.contains(&line), "{krate}/AGENTS.md lacks: {line}");
        }
        let externals: Vec<String> = iso
            .external
            .iter()
            .map(|(k, l)| format!("`{k}` may use {}", ticks(l)))
            .collect();
        let line = format!("External crates: {}.", externals.join("; "));
        assert!(page.contains(&line), "the design page lacks: {line}");
        let forbidden = format!("Forbidden to the group: {}", ticks(&iso.forbidden));
        assert!(
            page.contains(&forbidden),
            "the design page lacks: {forbidden}"
        );
        let dev = format!("As a dev-dependency only: {}.", ticks(&iso.dev_allow));
        assert!(page.contains(&dev), "the design page lacks: {dev}");
        for (krate, rule) in &iso.paths {
            let line = if rule.allow.is_empty() {
                format!("- `{krate}`: no path at all.")
            } else {
                format!("- `{krate}`: {}.", ticks(&rule.allow))
            };
            assert!(page.contains(&line), "the design page lacks: {line}");
        }
        assert!(
            page.contains(
                "`craft-api` is plumbing that every crate of the group but `fc-cert` may use"
            ),
            "the design page does not say that craft-api is open"
        );
        let agents = read_repo("xtask/AGENTS.md");
        assert!(
            agents.contains("`craft-api` is plumbing"),
            "xtask/AGENTS.md"
        );
    }

    #[test]
    fn in_group_is_the_list_of_members() {
        let t = real();
        let iso = equiv(&t);
        for yes in ["fc-equiv", "craft-model-aig", "craft-model"] {
            assert!(iso.in_group(yes), "{yes}");
        }
        for no in [
            "fc-equivx",
            "fc-equivalent",
            "fc-equi",
            "xfc-equiv",
            "craft-api",
        ] {
            assert!(!iso.in_group(no), "{no}");
        }
        assert_eq!(iso.look_alike("fc-equivx"), Some("fc-"));
        assert_eq!(iso.look_alike("craft-model-x"), Some("craft-model"));
        assert_eq!(
            iso.look_alike("craft-word-model-x"),
            Some("craft-word-model")
        );
        assert_eq!(iso.look_alike("craft-model-aig"), None);
        assert_eq!(iso.look_alike("craft-api"), None);
        let exact = table("[isolated.g]\nmembers = [\"fc-equiv\"]\nprefixes = []\n");
        let iso = &exact.isolated["g"];
        assert!(iso.in_group("fc-equiv"));
        assert!(!iso.in_group("craft-model-aig"));
    }

    /// A group whose members share no prefix; the look-alike prefix is `fc-`.
    fn fixture_group() -> Table {
        table(
            "[layers]\nfc-a = 1\ncraft-b = 1\nfc-new = 1\n\
             [isolated.g]\nmembers = [\"fc-a\", \"craft-b\"]\nprefixes = [\"fc-\"]\n\
             closed = { \"fc-a\" = [] }\n\
             [isolated.g.allow]\n\"craft-b\" = [\"craft-api\"]\n\
             [isolated.g.shared]\n\"craft-api\" = []\n",
        )
    }

    fn fixture_found(pkgs: &[(&str, &[&str])]) -> Vec<String> {
        isolated_violations(&fixture_group(), &meta(pkgs))
    }

    #[test]
    fn a_group_without_a_common_prefix_is_judged_by_its_members() {
        let ok = fixture_found(&[
            ("fc-a", &[]),
            ("craft-b", &["craft-api"]),
            ("craft-api", &[]),
        ]);
        assert_eq!(ok, Vec::<String>::new());
        // `craft-b` is a member although it has no `fc-` prefix: it may not use `sc-io`.
        let v = fixture_found(&[
            ("fc-a", &[]),
            ("craft-b", &["craft-api", "sc-io"]),
            ("craft-api", &[]),
            ("sc-io", &[]),
        ]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("craft-b") && v[0].contains("sc-io"), "{v:?}");
    }

    #[test]
    fn an_unlisted_look_alike_of_a_group_is_an_error() {
        let v = fixture_found(&[
            ("fc-a", &[]),
            ("craft-b", &["craft-api"]),
            ("fc-new", &["sc-io"]),
            ("craft-api", &[]),
            ("sc-io", &[]),
        ]);
        assert_eq!(v.len(), 1, "{v:?}");
        for part in [
            "fc-new",
            "`fc-`",
            "[isolated.g]",
            "`members`",
            "xtask/layers.toml",
        ] {
            assert!(v[0].contains(part), "{part}: {v:?}");
        }
    }

    #[test]
    fn a_listed_member_that_is_no_workspace_crate_is_an_error() {
        let v = fixture_found(&[("fc-a", &[]), ("craft-api", &[])]);
        assert!(
            v.iter().any(|s| s.contains("craft-b")
                && s.contains("`members`")
                && s.contains("not a workspace crate")),
            "{v:?}"
        );
    }

    fn fixture_pkgs() -> Metadata {
        meta(&[
            ("fc-a", &[]),
            ("craft-b", &["craft-api"]),
            ("fc-new", &[]),
            ("craft-api", &[]),
        ])
    }

    fn fixture_with(edit: impl FnOnce(&mut Isolated)) -> Vec<String> {
        let mut t = fixture_group();
        edit(t.isolated.get_mut("g").unwrap_or_else(|| panic!("g")));
        isolated_violations(&t, &fixture_pkgs())
    }

    #[test]
    fn a_workspace_crate_that_left_the_members_but_kept_its_entries_is_an_error() {
        // `craft-b` is a workspace crate with an `allow` entry; `fc-a` has a `closed` entry.
        let v = fixture_with(|iso| iso.members.retain(|m| m != "craft-b"));
        assert!(
            v.iter().any(|s| s
                .contains("craft-b is named in [isolated.g] `allow` but is not in its `members`")),
            "{v:?}"
        );
        let v = fixture_with(|iso| iso.members.retain(|m| m != "fc-a"));
        assert!(
            v.iter().any(|s| s
                .contains("fc-a is named in [isolated.g] `closed` but is not in its `members`")),
            "{v:?}"
        );
        // A stray key is one message, not also a look-alike message (`fc-a` has the prefix).
        assert_eq!(v.iter().filter(|s| s.contains("fc-a")).count(), 1, "{v:?}");
        let v = fixture_with(|iso| {
            iso.external.insert("craft-b".to_owned(), Vec::new());
            iso.members.retain(|m| m != "craft-b");
        });
        assert!(v.iter().any(|s| s.contains("`external`")), "{v:?}");
    }

    #[test]
    fn a_crate_that_is_missing_from_the_workspace_is_reported_once() {
        let t = fixture_group();
        let mut t = t;
        let iso = t.isolated.get_mut("g").unwrap_or_else(|| panic!("g"));
        iso.members.push("fc-gone".to_owned());
        iso.allow.insert("fc-gone".to_owned(), Vec::new());
        iso.external.insert("fc-gone".to_owned(), Vec::new());
        iso.build_allow.push("fc-gone".to_owned());
        let v = isolated_violations(&t, &fixture_pkgs());
        let gone: Vec<&String> = v.iter().filter(|s| s.contains("fc-gone")).collect();
        assert_eq!(gone.len(), 1, "{v:?}");
        for part in [
            "not a workspace crate",
            "`members`",
            "`allow`",
            "`external`",
        ] {
            assert!(gone[0].contains(part), "{part}: {gone:?}");
        }
        // Also when the crate is not a member: one message, not a second "not in `members`".
        let iso = t.isolated.get_mut("g").unwrap_or_else(|| panic!("g"));
        iso.members.retain(|m| m != "fc-gone");
        let v = isolated_violations(&t, &fixture_pkgs());
        let gone: Vec<&String> = v.iter().filter(|s| s.contains("fc-gone")).collect();
        assert_eq!(gone.len(), 1, "{v:?}");
        assert!(gone[0].contains("not a workspace crate"), "{gone:?}");
    }

    #[test]
    fn not_members_admit_a_look_alike_only_with_a_reason() {
        let v = fixture_with(|iso| {
            iso.not_members
                .insert("fc-new".to_owned(), "a tool, not a checker".to_owned());
        });
        assert_eq!(v, Vec::<String>::new());
        // The message of a look-alike names the table.
        let v = fixture_with(|_| {});
        assert!(
            v.iter()
                .any(|s| s.contains("fc-new") && s.contains("`not-members`")),
            "{v:?}"
        );
        // Each refused entry.
        let cases: [(&str, &str, &str); 4] = [
            ("fc-a", "why", "is in `members`"),
            ("craft-api", "why", "starts with none of `prefixes`"),
            ("fc-new", "  ", "has an empty reason"),
            ("fc-nope", "why", "is not a workspace crate"),
        ];
        for (name, reason, want) in cases {
            let v = fixture_with(|iso| {
                iso.not_members.insert(name.to_owned(), reason.to_owned());
            });
            assert!(
                v.iter().any(|s| s.contains(name) && s.contains(want)),
                "{name}: {v:?}"
            );
        }
    }

    #[test]
    fn empty_members_and_prefixes_are_errors() {
        let v = fixture_with(|iso| iso.members.clear());
        assert!(
            v.iter().any(|s| s.contains("empty `members` list")),
            "{v:?}"
        );
        let v = fixture_with(|iso| iso.prefixes.clear());
        assert!(
            v.iter().any(|s| s.contains("empty `prefixes` list")),
            "{v:?}"
        );
        let v = fixture_with(|iso| iso.prefixes.push(String::new()));
        assert!(
            v.iter().any(|s| s.contains("empty entry in `prefixes`")),
            "{v:?}"
        );
        // An empty entry matches no crate as a look-alike (it would match every name).
        assert!(v.iter().all(|s| !s.contains("starts with ``")), "{v:?}");
    }

    #[test]
    fn the_allow_list_message_says_where_to_add_a_crate() {
        let t = real();
        let v = found_one(&t, "fc-rtl", &["sc-timing"]);
        for part in [
            "add it to `members` of [isolated.equiv]",
            "`allow` and `shared`",
        ] {
            assert!(v[0].contains(part), "{part}: {v:?}");
        }
    }

    #[test]
    fn every_workspace_crate_has_a_layer_or_a_reason() {
        let t = table("[layers]\ncraft-core = 0\n[no-layer]\nxtask = \"tooling\"\n");
        let ok = meta(&[("craft-core", &[]), ("xtask", &[])]);
        assert_eq!(violations(&t, &ok), Vec::<String>::new());
        // A crate without `sc-` in its name is not exempt.
        let v = violations(
            &t,
            &meta(&[("craft-core", &[]), ("xtask", &[]), ("fc-x", &[])]),
        );
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("fc-x has no layer") && v[0].contains("[no-layer]"),
            "{v:?}"
        );
        // A bad entry: no such crate, a layer too, an empty reason.
        let t = table(
            "[layers]\ncraft-core = 0\n[no-layer]\nxtask = \"\"\ncraft-core = \"x\"\ngone = \"x\"\n",
        );
        let v = violations(&t, &meta(&[("craft-core", &[]), ("xtask", &[])]));
        for part in [
            "gone in [no-layer] is not a workspace crate",
            "craft-core is in [no-layer] and also",
            "xtask in [no-layer] has an empty reason",
        ] {
            assert!(v.iter().any(|s| s.contains(part)), "{part}: {v:?}");
        }
    }

    #[test]
    fn the_mutation_table_must_name_a_workspace_crate_with_the_feature() {
        let mut t = table("[mutation]\ncrate = \"m\"\nfeature = \"f\"\n");
        let mut m = meta(&[("m", &[])]);
        assert!(mutation_config_violations(&t, &m)[0].contains("no feature f"));
        m.packages[0].features.insert("f".to_owned(), Vec::new());
        assert_eq!(mutation_config_violations(&t, &m), Vec::<String>::new());
        let v = mutation_config_violations(&t, &meta(&[("other", &[])]));
        assert!(
            v[0].contains("m in [mutation] is not a workspace crate"),
            "{v:?}"
        );
        t.mutation = None;
        assert!(mutation_config_violations(&t, &m)[0].contains("no [mutation] table"));
    }

    #[test]
    fn the_real_mutation_table_and_no_layer_table_match_the_workspace() {
        let t = real();
        let m = t.mutation.as_ref().unwrap_or_else(|| panic!("[mutation]"));
        assert_eq!(
            (m.krate.as_str(), m.feature.as_str()),
            (MUTATION_CRATE, MUTATION_FEATURE)
        );
    }

    #[test]
    fn empty_command_prefixes_are_errors() {
        for (list, want) in [("[]", "is empty"), ("[\"\"]", "has an empty entry")] {
            let src = format!(
                "[app]\ncrate = \"sc-app\"\ncommand-layer = 4\ncommand-prefixes = {list}\n\
                 pass-layers = [2]\nmodules = []\ncommands = []\n"
            );
            let v = roles::violations(Path::new("."), &table(&src), &meta(&[]));
            assert!(
                v.iter()
                    .any(|s| s.contains("command-prefixes") && s.contains(want)),
                "{list}: {v:?}"
            );
        }
    }

    #[test]
    fn command_crates_are_named_by_the_prefixes_of_the_table() {
        let src = "[layers]\nfc-cmd-x = 4\ncraft-cmd-y = 4\nother-z = 4\n\
                   [app]\ncrate = \"sc-app\"\ncommand-layer = 4\n\
                   command-prefixes = [\"fc-cmd-\", \"craft-cmd-\"]\n\
                   pass-layers = [2]\nmodules = []\ncommands = []\n";
        let t = table(src);
        let m = meta(&[("fc-cmd-x", &[]), ("craft-cmd-y", &[]), ("other-z", &[])]);
        let v = roles::violations(Path::new("."), &t, &m);
        assert_eq!(v.len(), 1, "{v:?}");
        for part in [
            "other-z",
            "command-prefixes",
            "fc-cmd-, craft-cmd-",
            "xtask/layers.toml",
        ] {
            assert!(v[0].contains(part), "{part}: {v:?}");
        }
    }

    #[test]
    fn reader_edges_of_algorithm_crates_are_refused() {
        let t = table("[readers]\ncrates = [\"sc-io\"]\nusers = [\"sc-app\"]\n");
        let m = meta(&[("sc-timing", &["sc-io"]), ("sc-io", &[]), ("sc-app", &[])]);
        let v = reader_violations(&t, &m);
        assert_eq!(v.len(), 1, "{v:?}");
        assert_eq!(
            v[0],
            "sc-timing depends on the reader sc-io; use it as a dev-dependency or add sc-timing to [readers] users"
        );
        let m = meta(&[("sc-timing", &["dev:sc-io"]), ("sc-io", &[])]);
        assert_eq!(reader_violations(&t, &m), Vec::<String>::new());
        let m = meta(&[("sc-timing", &["build:sc-io"]), ("sc-io", &[])]);
        assert_eq!(reader_violations(&t, &m).len(), 1);
        let m = meta(&[("sc-app", &["sc-io"]), ("sc-io", &[])]);
        assert_eq!(reader_violations(&t, &m), Vec::<String>::new());
        let t = table("[readers]\ncrates = [\"sc-io\", \"craft-lef\"]\nusers = []\n");
        let m = meta(&[("sc-io", &["craft-lef"]), ("craft-lef", &[])]);
        assert_eq!(reader_violations(&t, &m), Vec::<String>::new());
    }

    #[test]
    fn real_table_refuses_a_reader_edge_from_the_timer() {
        let t = real();
        let m = meta(&[("sc-timing", &["sc-io"]), ("sc-io", &[])]);
        assert_eq!(
            reader_violations(&t, &m),
            [
                "sc-timing depends on the reader sc-io; use it as a dev-dependency or add sc-timing to [readers] users"
            ]
        );
        let m = meta(&[("sc-timing", &["dev:sc-io"]), ("sc-io", &[])]);
        assert_eq!(reader_violations(&t, &m), Vec::<String>::new());
        assert!(t.readers.crates.contains(&"sc-io".to_owned()));
    }

    #[test]
    fn a_misspelled_readers_table_does_not_parse() {
        for src in [
            "[reader]\ncrates = [\"sc-io\"]\nusers = []\n",
            "[readers]\ncrate = [\"sc-io\"]\nusers = []\n",
            "[readers]\ncrates = [\"sc-io\"]\nuser = []\n",
            "[readers]\ncrates = [\"sc-io\"]\n",
        ] {
            let e = toml::from_str::<Table>(src)
                .err()
                .unwrap_or_else(|| panic!("{src}"));
            let e = e.to_string();
            assert!(
                e.contains("unknown field") || e.contains("missing field"),
                "{e}"
            );
        }
        let e = toml::from_str::<Table>("[reader]\ncrates = []\n")
            .err()
            .unwrap()
            .to_string();
        assert!(e.contains("unknown field `reader`"), "{e}");
    }

    #[test]
    fn workspace_passes() {
        let root = crate::xtask_dir().join("..");
        check(&root).unwrap_or_else(|e| panic!("{e}"));
    }
}
