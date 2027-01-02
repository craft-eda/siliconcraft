//! The command layer and `sc-app` checks (`[app]` in `layers.toml`).
//!
//! Two checks. The layout check reads the top-level entries of `crates/sc-app/src` and fails
//! on an entry that neither `modules` nor `pending` names, and on a listed name that does not
//! exist. The role scan parses the Rust files of every workspace crate that has a layer (outside
//! `tests/`, `benches/`, `examples/` and `#[cfg(test)]` code) and finds the impls of the traits
//! that give a type a role: a command (`craft_api::command::Command`, `ErasedCommand`) and a pass
//! (`craft_pass::Pass`, `Subject`, `Check`). A command may be implemented in a crate of the command
//! layer, in `craft-api` (the blanket impl of `ErasedCommand`) and in the files of `sc-app` that
//! `commands` and `pending` name; a pass family trait only in the crates of `pass-layers`.
//!
//! The trait of an `impl` is resolved through the `use` items in scope (renames, groups, `self`,
//! globs, `extern crate`) and through full paths, so `use craft_pass::Pass as P; impl P<..> for` is
//! found. A path that a crate re-exports under another crate's name is not followed: the traits
//! have no re-export, and a re-export would be a change of this table.
//!
//! Cost: each file is parsed once and visited once, files in parallel.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use syn::visit::Visit;
use syn::{Attribute, Item, ItemImpl, ItemUse, Meta, UseTree};

use super::{Metadata, Package, Table};

/// The `[app]` table.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct App {
    /// The crate that holds the session, the registry and the flow runner.
    #[serde(rename = "crate")]
    pub krate: String,
    /// The layer of the command crates.
    #[serde(rename = "command-layer")]
    pub command_layer: u8,
    /// The prefixes that the name of a command crate starts with.
    #[serde(rename = "command-prefixes")]
    pub command_prefixes: Vec<String>,
    /// The layers of the crates that may hold passes and subjects.
    #[serde(rename = "pass-layers")]
    pub pass_layers: Vec<u8>,
    /// The entries of the source folder of `krate` that stay.
    pub modules: Vec<String>,
    /// The entries among `modules` that may hold commands.
    pub commands: Vec<String>,
    /// The entries that still have to move, with the slice that moves each.
    #[serde(default)]
    pub pending: BTreeMap<String, String>,
    /// The files of a command crate that may hold a pass until it moves down, as
    /// `<crate>/<path from src>`, each with the reason and the issue that removes the entry.
    #[serde(default, rename = "pass-exceptions")]
    pub pass_exceptions: BTreeMap<String, String>,
}

/// The roles a trait gives. The text is what a finding prints.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Role {
    Command,
    Pass,
}

/// The role of the trait with the resolved path `path`, and its name.
fn role_of(path: &[String]) -> Option<(Role, &str)> {
    let (first, last) = (path.first()?, path.last()?);
    match (first.as_str(), last.as_str()) {
        ("craft_api", "Command" | "ErasedCommand") => Some((Role::Command, last)),
        ("craft_pass", "Pass" | "Subject" | "Check") => Some((Role::Pass, last)),
        _ => None,
    }
}

/// The findings of the layout of the source folder of the `[app]` crate. `entries` are the names
/// of its top-level files and folders.
pub(super) fn layout_violations(app: &App, entries: &BTreeSet<String>) -> Vec<String> {
    let mut out = Vec::new();
    let listed: BTreeSet<&str> = app
        .modules
        .iter()
        .map(String::as_str)
        .chain(app.pending.keys().map(String::as_str))
        .collect();
    for name in entries {
        if !listed.contains(name.as_str()) {
            out.push(format!(
                "{}/src/{name} is in neither `modules` nor `[app.pending]` of `[app]`; a new module of the application core is added to `modules`, anything else belongs in a command crate or a domain crate",
                app.krate
            ));
        }
    }
    for name in &listed {
        if !entries.contains(*name) {
            out.push(format!(
                "`[app]` lists {}/src/{name}, which does not exist; delete the entry",
                app.krate
            ));
        }
    }
    for name in &app.modules {
        if app.pending.contains_key(name) {
            out.push(format!(
                "`[app]` lists {name} in `modules` and in `[app.pending]`"
            ));
        }
    }
    for name in &app.commands {
        if !app.modules.contains(name) {
            out.push(format!(
                "`[app] commands` names {name}, which is not in `modules`"
            ));
        }
    }
    out
}

/// What the scan of one file needs to know about its crate.
pub(super) struct FileCtx<'a> {
    pub app: &'a App,
    pub krate: &'a str,
    pub layer: u8,
    /// The path of the file from the `src` folder of its crate, with `/`.
    pub rel: &'a str,
    /// The path to print.
    pub shown: &'a str,
}

impl FileCtx<'_> {
    /// The first path entry under `src`: `opt` for `opt/mod.rs`, `registry.rs` for itself.
    fn top(&self) -> &str {
        self.rel.split('/').next().unwrap_or("")
    }

    /// Whether this file may hold commands.
    fn may_hold_commands(&self) -> bool {
        if self.layer == self.app.command_layer || self.krate == "craft-api" {
            return true;
        }
        self.krate == self.app.krate
            && (self.app.commands.iter().any(|c| c == self.top())
                || self.app.pending.contains_key(self.top()))
    }

    fn may_hold_passes(&self) -> bool {
        self.app.pass_layers.contains(&self.layer)
            || self
                .app
                .pass_exceptions
                .contains_key(&format!("{}/{}", self.krate, self.rel))
    }
}

/// The names in scope of one module or block.
#[derive(Default)]
struct Names {
    /// A name or alias to the full path it stands for.
    alias: BTreeMap<String, Vec<String>>,
    /// The paths of the glob imports.
    globs: Vec<Vec<String>>,
}

impl Names {
    fn add_tree(&mut self, tree: &UseTree, prefix: &mut Vec<String>) {
        match tree {
            UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                self.add_tree(&p.tree, prefix);
                prefix.pop();
            }
            UseTree::Name(n) => {
                let name = n.ident.to_string();
                if name == "self" {
                    if let Some(last) = prefix.last() {
                        self.alias.insert(last.clone(), prefix.clone());
                    }
                } else {
                    let mut full = prefix.clone();
                    full.push(name.clone());
                    self.alias.insert(name, full);
                }
            }
            UseTree::Rename(r) => {
                let name = r.ident.to_string();
                let mut full = prefix.clone();
                if name != "self" {
                    full.push(name);
                }
                self.alias.insert(r.rename.to_string(), full);
            }
            UseTree::Glob(_) => self.globs.push(prefix.clone()),
            UseTree::Group(g) => {
                for t in &g.items {
                    self.add_tree(t, prefix);
                }
            }
        }
    }

    fn add_item(&mut self, item: &Item) {
        match item {
            Item::Use(ItemUse { tree, .. }) => self.add_tree(tree, &mut Vec::new()),
            Item::ExternCrate(e) => {
                let name = e.ident.to_string();
                let alias = e
                    .rename
                    .as_ref()
                    .map_or_else(|| name.clone(), |(_, a)| a.to_string());
                self.alias.insert(alias, vec![name]);
            }
            _ => {}
        }
    }
}

/// Whether the attributes make the item test code: `#[test]`, `#[cfg(test)]` and a `cfg` that
/// names `test` and no `not`.
pub(crate) fn is_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        if a.path().is_ident("test") {
            return true;
        }
        if !a.path().is_ident("cfg") {
            return false;
        }
        let Meta::List(list) = &a.meta else {
            return false;
        };
        let mut test = false;
        let mut not = false;
        for t in list.tokens.clone() {
            if let proc_macro2::TokenTree::Ident(i) = &t {
                test |= i == "test";
                not |= i == "not";
            }
        }
        test && !not
    })
}

struct Roles<'a, 'f> {
    ctx: &'a FileCtx<'f>,
    scopes: Vec<Names>,
    out: Vec<String>,
}

impl Roles<'_, '_> {
    /// The path with its first segment replaced by what a name in scope stands for, and a glob
    /// import tried for a bare name. `crate::` is the crate itself.
    fn resolve(&self, path: &syn::Path) -> Vec<String> {
        let segs: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        let Some(first) = segs.first() else {
            return segs;
        };
        if first == "crate" {
            let mut v = vec![self.ctx.krate.replace('-', "_")];
            v.extend(segs[1..].iter().cloned());
            return v;
        }
        for scope in self.scopes.iter().rev() {
            if let Some(full) = scope.alias.get(first) {
                let mut v = full.clone();
                v.extend(segs[1..].iter().cloned());
                return v;
            }
        }
        if segs.len() == 1 {
            for scope in self.scopes.iter().rev() {
                for glob in &scope.globs {
                    let mut v = glob.clone();
                    v.push(first.clone());
                    if role_of(&v).is_some() {
                        return v;
                    }
                }
            }
        }
        segs
    }

    fn with_scope(
        &mut self,
        items: impl IntoIterator<Item = impl std::borrow::Borrow<Item>>,
        f: impl FnOnce(&mut Self),
    ) {
        let mut names = Names::default();
        for item in items {
            names.add_item(item.borrow());
        }
        self.scopes.push(names);
        f(self);
        self.scopes.pop();
    }

    fn judge(&mut self, imp: &ItemImpl) {
        let Some((_, path, _)) = &imp.trait_ else {
            return;
        };
        let full = self.resolve(path);
        let Some((role, name)) = role_of(&full) else {
            return;
        };
        let ctx = self.ctx;
        let line = imp.impl_token.span.start().line;
        let (ok, reason) = match role {
            Role::Command => (
                ctx.may_hold_commands(),
                "a command lives in a command crate (or in the files `[app] commands` and `[app.pending]` name)",
            ),
            Role::Pass => (
                ctx.may_hold_passes(),
                "a pass, subject or check lives in a domain crate (layers 2 and 3) on the `craft-pass` contract",
            ),
        };
        if !ok {
            self.out.push(format!(
                "{}:{line}: `impl {name}` in {} (L{}): {reason}",
                ctx.shown, ctx.krate, ctx.layer
            ));
        }
    }
}

impl<'ast> Visit<'ast> for Roles<'_, '_> {
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        if is_test(&m.attrs) {
            return;
        }
        if let Some((_, items)) = &m.content {
            self.with_scope(items, |s| {
                for i in items {
                    s.visit_item(i);
                }
            });
        }
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        if !is_test(&f.attrs) {
            syn::visit::visit_item_fn(self, f);
        }
    }

    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        if !is_test(&f.attrs) {
            syn::visit::visit_impl_item_fn(self, f);
        }
    }

    fn visit_item_impl(&mut self, imp: &'ast ItemImpl) {
        if is_test(&imp.attrs) {
            return;
        }
        self.judge(imp);
        syn::visit::visit_item_impl(self, imp);
    }

    fn visit_block(&mut self, b: &'ast syn::Block) {
        let items: Vec<&Item> = b
            .stmts
            .iter()
            .filter_map(|s| match s {
                syn::Stmt::Item(i) => Some(i),
                _ => None,
            })
            .collect();
        self.with_scope(items, |s| syn::visit::visit_block(s, b));
    }
}

/// The findings of the roles in one source text. A file that does not parse is a finding.
pub(super) fn scan_source(ctx: &FileCtx<'_>, text: &str) -> Vec<String> {
    let file = match syn::parse_file(text) {
        Ok(f) => f,
        Err(e) => return vec![format!("{}: does not parse: {e}", ctx.shown)],
    };
    if is_test(&file.attrs) {
        return Vec::new();
    }
    let mut roles = Roles {
        ctx,
        scopes: Vec::new(),
        out: Vec::new(),
    };
    roles.with_scope(&file.items, |s| {
        for i in &file.items {
            s.visit_item(i);
        }
    });
    roles.out
}

/// The out-of-line modules that `text` declares (`mod name;`), as the files they may be in
/// (the one that exists is used) and whether the declaration is test code (`#[cfg(test)]`).
fn declared_mods(file: &Path, text: &str) -> Vec<(Vec<PathBuf>, bool)> {
    let Ok(parsed) = syn::parse_file(text) else {
        return Vec::new();
    };
    let dir = file.parent().unwrap_or_else(|| Path::new(""));
    let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let base = if matches!(stem, "mod" | "lib" | "main") {
        dir.to_path_buf()
    } else {
        dir.join(stem)
    };
    let mut out = Vec::new();
    for item in &parsed.items {
        let Item::Mod(m) = item else {
            continue;
        };
        if m.content.is_some() {
            continue;
        }
        let name = m.ident.to_string();
        let explicit = m.attrs.iter().find_map(|a| match &a.meta {
            Meta::NameValue(nv) if nv.path.is_ident("path") => match &nv.value {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }) => Some(s.value()),
                _ => None,
            },
            _ => None,
        });
        let candidates = match explicit {
            Some(p) => vec![dir.join(p)],
            None => vec![
                base.join(format!("{name}.rs")),
                base.join(&name).join("mod.rs"),
            ],
        };
        out.push((candidates, is_test(&m.attrs)));
    }
    out
}

/// The `.rs` files under `dir`, without the folders that hold test and example code.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>, problems: &mut Vec<String>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            problems.push(format!("cannot read {}: {e}", dir.display()));
            return;
        }
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            rust_files(&path, out, problems);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// The layout of the `[app]` crate and the role scan of every crate with a layer.
#[allow(
    clippy::disallowed_methods,
    reason = "a progress figure on stderr, never a result"
)]
pub(super) fn violations(root: &Path, table: &Table, meta: &Metadata) -> Vec<String> {
    let started = std::time::Instant::now();
    let Some(app) = &table.app else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if app.command_prefixes.is_empty() {
        out.push(
            "`command-prefixes` of [app] in xtask/layers.toml is empty; every crate on the \
             command layer would be refused"
                .to_owned(),
        );
    }
    if app.command_prefixes.iter().any(String::is_empty) {
        out.push(
            "`command-prefixes` of [app] in xtask/layers.toml has an empty entry, which every \
             name starts with"
                .to_owned(),
        );
    }
    let members: Vec<&Package> = meta
        .packages
        .iter()
        .filter(|p| meta.workspace_members.contains(&p.id))
        .collect();
    for (name, layer) in &table.layers {
        if *layer == app.command_layer && !app.command_prefixes.iter().any(|p| name.starts_with(p))
        {
            out.push(format!(
                "{name} is on the command layer ({}) but its name starts with none of \
                 `command-prefixes` ({}) of [app] in xtask/layers.toml",
                app.command_layer,
                app.command_prefixes.join(", ")
            ));
        }
    }
    let mut jobs: Vec<Job> = Vec::new();
    for pkg in &members {
        let Some(&layer) = table.layers.get(&pkg.name) else {
            continue;
        };
        let Some(dir) = Path::new(&pkg.manifest_path).parent() else {
            continue;
        };
        let src = dir.join("src");
        if pkg.name == app.krate {
            match std::fs::read_dir(&src) {
                Ok(rd) => {
                    let entries: BTreeSet<String> = rd
                        .filter_map(Result::ok)
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect();
                    out.extend(layout_violations(app, &entries));
                }
                Err(e) => out.push(format!("cannot read {}: {e}", src.display())),
            }
        }
        let mut files = Vec::new();
        rust_files(&src, &mut files, &mut out);
        for f in files {
            jobs.push((pkg.name.clone(), layer, f, src.display().to_string()));
        }
    }
    out.extend(scan_files(root, app, &jobs));
    eprintln!(
        "layering: role scan took {} ms",
        started.elapsed().as_millis()
    );
    out
}

/// A file's findings and the out-of-line modules it declares.
struct FileScan {
    file: PathBuf,
    found: Vec<String>,
    mods: Vec<(Vec<PathBuf>, bool)>,
}

/// The files to scan: crate name, layer, file and the `src` folder of the crate.
type Job = (String, u8, PathBuf, String);

/// Scans the files, in parallel; the findings come in file order, so the output does not depend
/// on the thread count. A file that a `#[cfg(test)] mod name;` declaration pulls in is test
/// code, and so is every file that file declares.
#[allow(
    clippy::disallowed_methods,
    reason = "tooling: the findings are joined in file order, so the thread count changes no output"
)]
fn scan_files(root: &Path, app: &App, jobs: &[Job]) -> Vec<String> {
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let chunk = jobs.len().div_ceil(threads).max(1);
    let results: Vec<Vec<FileScan>> = std::thread::scope(|s| {
        let handles: Vec<_> = jobs
            .chunks(chunk)
            .map(|part| s.spawn(move || part.iter().map(|j| scan_job(root, app, j)).collect()))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_default())
            .collect()
    });
    let all: Vec<FileScan> = results.into_iter().flatten().collect();
    let mut test_files: BTreeSet<PathBuf> = BTreeSet::new();
    let mut queue: Vec<PathBuf> = Vec::new();
    for f in &all {
        for (cands, test) in &f.mods {
            if *test {
                queue.extend(cands.iter().cloned());
            }
        }
    }
    let by_file: BTreeMap<&PathBuf, &Vec<(Vec<PathBuf>, bool)>> =
        all.iter().map(|f| (&f.file, &f.mods)).collect();
    while let Some(f) = queue.pop() {
        if test_files.insert(f.clone())
            && let Some(mods) = by_file.get(&f)
        {
            for (cands, _) in *mods {
                queue.extend(cands.iter().cloned());
            }
        }
    }
    all.iter()
        .filter(|f| !test_files.contains(&f.file))
        .flat_map(|f| f.found.iter().cloned())
        .collect()
}

fn scan_job(root: &Path, app: &App, job: &Job) -> FileScan {
    let (krate, layer, file, src) = job;
    let Ok(text) = std::fs::read_to_string(file) else {
        return FileScan {
            file: file.clone(),
            found: vec![format!("cannot read {}", file.display())],
            mods: Vec::new(),
        };
    };
    let rel = file
        .strip_prefix(src)
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/");
    let shown = file
        .strip_prefix(root)
        .unwrap_or(file)
        .display()
        .to_string();
    let ctx = FileCtx {
        app,
        krate,
        layer: *layer,
        rel: &rel,
        shown: &shown,
    };
    FileScan {
        file: file.clone(),
        found: scan_source(&ctx, &text),
        mods: declared_mods(file, &text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn real() -> App {
        let path = crate::xtask_dir().join("layers.toml");
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{e}"));
        let table: Table = toml::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
        table.app.unwrap_or_else(|| panic!("no [app] table"))
    }

    fn scan(krate: &str, layer: u8, rel: &str, text: &str) -> Vec<String> {
        let app = real();
        let ctx = FileCtx {
            app: &app,
            krate,
            layer,
            rel,
            shown: rel,
        };
        scan_source(&ctx, text)
    }

    const CMD: &str = "use craft_api::command::Command;\nstruct C;\nimpl Command<Ctx> for C {}\n";
    const PASS: &str = "use craft_pass::Pass;\nstruct P;\nimpl Pass<S> for P {}\n";

    #[test]
    fn a_pass_in_sc_app_fails() {
        let v = scan("sc-app", 5, "registry.rs", PASS);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("impl Pass") && v[0].contains("sc-app (L5)"),
            "{v:?}"
        );
        assert!(v[0].starts_with("registry.rs:3:"), "{v:?}");
    }

    #[test]
    fn a_pass_in_a_command_crate_fails() {
        let v = scan("sc-cmd-front", 4, "synth/map.rs", PASS);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-cmd-front (L4)"), "{v:?}");
    }

    #[test]
    fn a_pass_in_a_domain_crate_is_fine() {
        assert_eq!(
            scan("sc-synth", 3, "scorr/mod.rs", PASS),
            Vec::<String>::new()
        );
        assert_eq!(scan("craft-pass", 2, "run.rs", PASS), Vec::<String>::new());
    }

    #[test]
    fn a_pass_exception_covers_its_file_only() {
        let mut app = real();
        app.pass_exceptions
            .insert("sc-cmd-synth/kept_pass.rs".to_owned(), "#0".to_owned());
        let scan_with = |krate: &str, rel: &str| {
            let ctx = FileCtx {
                app: &app,
                krate,
                layer: 4,
                rel,
                shown: rel,
            };
            scan_source(&ctx, PASS)
        };
        assert_eq!(
            scan_with("sc-cmd-synth", "kept_pass.rs"),
            Vec::<String>::new()
        );
        assert_eq!(scan_with("sc-cmd-synth", "other.rs").len(), 1);
        assert_eq!(scan_with("sc-cmd-pass", "kept_pass.rs").len(), 1);
    }

    #[test]
    fn a_command_in_a_domain_crate_fails() {
        for (krate, layer) in [("sc-timing", 3), ("sc-io", 2), ("craft-cli", 6)] {
            let v = scan(krate, layer, "query.rs", CMD);
            assert_eq!(v.len(), 1, "{krate}: {v:?}");
            assert!(v[0].contains("impl Command"), "{v:?}");
        }
    }

    #[test]
    fn a_command_in_a_command_crate_is_fine() {
        assert_eq!(
            scan("sc-cmd-timing", 4, "opt/buffer.rs", CMD),
            Vec::<String>::new()
        );
    }

    #[test]
    fn commands_stay_in_the_listed_files_of_sc_app() {
        assert_eq!(scan("sc-app", 5, "builtin.rs", CMD), Vec::<String>::new());
        assert_eq!(scan("sc-app", 5, "passes.rs", CMD).len(), 1, "passes.rs");
        assert!(
            scan("sc-app", 5, "power/report.rs", CMD).is_empty(),
            "pending"
        );
        for rel in ["registry.rs", "session/script.rs", "flow.rs", "lib.rs"] {
            assert_eq!(scan("sc-app", 5, rel, CMD).len(), 1, "{rel}");
        }
    }

    #[test]
    fn sc_api_may_implement_its_own_blanket_command() {
        let text =
            "impl<C, T: crate::command::Command<C>> crate::command::ErasedCommand<C> for T {}\n";
        assert_eq!(
            scan("craft-api", 0, "command.rs", text),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_renamed_import_is_found() {
        let text = "use craft_pass::Pass as P;\nimpl P<S> for X {}\n";
        assert_eq!(scan("sc-app", 5, "a.rs", text).len(), 1);
        let text = "use craft_pass as sp;\nimpl sp::Check<S> for X {}\n";
        assert_eq!(scan("sc-app", 5, "a.rs", text).len(), 1);
        let text = "use craft_pass::{self as sp, Pass};\nimpl sp::Subject for X {}\nimpl Pass<S> for Y {}\n";
        assert_eq!(scan("sc-app", 5, "a.rs", text).len(), 2);
        let text = "extern crate craft_pass as sp;\nimpl sp::Pass<S> for X {}\n";
        assert_eq!(scan("sc-app", 5, "a.rs", text).len(), 1);
        let text = "use craft_api::command::Command as Cmd;\nimpl Cmd<Ctx> for X {}\n";
        assert_eq!(scan("sc-timing", 3, "a.rs", text).len(), 1);
    }

    #[test]
    fn a_glob_and_a_full_path_are_found() {
        let text = "use craft_pass::*;\nimpl Pass<S> for X {}\n";
        assert_eq!(scan("sc-app", 5, "a.rs", text).len(), 1);
        let text =
            "impl craft_pass::Pass<S> for X {}\nimpl ::craft_api::command::Command<C> for Y {}\n";
        assert_eq!(scan("sc-timing", 3, "a.rs", text).len(), 1);
        assert_eq!(scan("sc-app", 5, "a.rs", text).len(), 2);
    }

    #[test]
    fn an_impl_in_a_function_body_is_found() {
        let text = "fn f() { use craft_pass::Pass; impl Pass<S> for X {} }\n";
        assert_eq!(scan("sc-app", 5, "a.rs", text).len(), 1);
    }

    #[test]
    fn test_code_and_other_traits_are_not_findings() {
        let text = "#[cfg(test)]\nmod tests {\n use craft_pass::Pass;\n impl Pass<S> for X {}\n}\n";
        assert_eq!(scan("sc-app", 5, "a.rs", text), Vec::<String>::new());
        let text = "use crossterm::Command;\nimpl Command for SetScrollRegion {}\n";
        assert_eq!(scan("craft-cli", 6, "a.rs", text), Vec::<String>::new());
        let text = "use craft_api::command::Command;\nimpl Command<C> for X {}\nmod m { use crossterm::Command; impl Command for Y {} }\n";
        assert_eq!(scan("craft-cli", 6, "a.rs", text).len(), 1);
        assert_eq!(
            scan("sc-timing", 3, "a.rs", "impl Drop for X {}\n"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn out_of_line_test_modules_are_found() {
        let text = "mod a;\n#[cfg(test)]\nmod b;\n#[cfg(test)]\n#[path = \"c_tests.rs\"]\nmod c;\n";
        let mods = declared_mods(Path::new("src/session.rs"), text);
        assert_eq!(mods.len(), 3);
        assert!(!mods[0].1 && mods[1].1 && mods[2].1);
        assert_eq!(mods[1].0[0], Path::new("src/session/b.rs"));
        assert_eq!(mods[2].0[0], Path::new("src/c_tests.rs"));
        let lib = declared_mods(Path::new("src/lib.rs"), "#[cfg(test)] mod t;");
        assert_eq!(lib[0].0[0], Path::new("src/t.rs"));
    }

    #[test]
    fn a_file_that_does_not_parse_is_a_finding() {
        assert_eq!(scan("sc-app", 5, "a.rs", "impl {").len(), 1);
    }

    fn entries(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The names of the real table, as a source folder would show them.
    fn all_names(app: &App) -> BTreeSet<String> {
        app.modules
            .iter()
            .chain(app.pending.keys())
            .cloned()
            .collect()
    }

    #[test]
    fn the_real_table_is_consistent() {
        let app = real();
        assert_eq!(
            layout_violations(&app, &all_names(&app)),
            Vec::<String>::new()
        );
        assert_eq!(app.command_layer, 4);
    }

    #[test]
    fn an_unlisted_sc_app_file_fails() {
        let app = real();
        let mut names = all_names(&app);
        names.insert("scratch.rs".into());
        let v = layout_violations(&app, &names);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("sc-app/src/scratch.rs"), "{v:?}");
    }

    #[test]
    fn a_stale_entry_fails() {
        let app = real();
        let mut names = all_names(&app);
        names.remove("power");
        let v = layout_violations(&app, &names);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(
            v[0].contains("sc-app/src/power") && v[0].contains("does not exist"),
            "{v:?}"
        );
        let _ = entries(&[]);
    }

    #[test]
    fn a_module_cannot_be_listed_twice() {
        let mut app = real();
        app.pending.insert("registry.rs".into(), "RF24".into());
        let v = layout_violations(&app, &all_names(&app));
        assert!(
            v.iter()
                .any(|m| m.contains("in `modules` and in `[app.pending]`")),
            "{v:?}"
        );
    }
}
