//! The source scan of the isolated groups, on the syntax tree of every Rust file.
//!
//! One scanner for the whole group. It parses each file with `syn`, visits every `use` tree,
//! every path (in expressions, types, patterns, attributes, visibilities), every `extern
//! crate`, and every attribute and macro. A macro, a `macro_rules!` body and an attribute
//! argument are token streams: the scan reads their tokens for the name of any workspace crate
//! and fails closed on a form it cannot read. A mention of a crate must be a path that the
//! group crate may use; for a crate with a path rule it must be a listed path. The files that a
//! crate pulls in with `#[path]` (also under `cfg_attr`) or `include!`, `include_str!` and
//! `include_bytes!`, in any delimiter, must stay inside the directory of the crate.
//!
//! The scan reads code. Comments and string contents are not code and are not read.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use proc_macro2::{Span, TokenStream, TokenTree};
use syn::parse::{ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::visit::Visit;
use syn::{Attribute, Expr, ExprLit, Lit, LitStr, Meta, MetaList, MetaNameValue, Token, UseTree};

use super::Isolated;

/// What a scan knows: the group, the crate whose files it reads and the workspace crates.
pub(super) struct Scope<'a> {
    pub iso: &'a Isolated,
    /// The group crate whose files are scanned.
    pub krate: &'a str,
    /// The workspace crates by their Rust name: `sc_word` is `sc-word`.
    pub idents: &'a BTreeMap<String, String>,
}

/// One path found in a file: its segments (the first names a crate), and whether it ends in a
/// glob.
struct Leaf {
    line: usize,
    segs: Vec<String>,
    glob: bool,
}

struct Finder<'a> {
    scope: &'a Scope<'a>,
    /// The file, relative to the directory of its crate.
    rel: &'a Path,
    shown: &'a str,
    out: Vec<String>,
}

fn line(span: Span) -> usize {
    span.start().line
}

/// The name of an identifier without the `r#` of a raw identifier.
fn norm(id: &syn::Ident) -> String {
    let s = id.to_string();
    match s.strip_prefix("r#") {
        Some(rest) => rest.to_owned(),
        None => s,
    }
}

/// Whether `lit`, a path relative to the directory of the file `rel` (inside the crate), stays
/// inside the crate.
pub(super) fn stays_inside(rel: &Path, lit: &str) -> bool {
    let mut depth: usize = rel.parent().map_or(0, |p| p.components().count());
    for c in Path::new(lit).components() {
        match c {
            Component::ParentDir => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => return false,
        }
    }
    true
}

/// The paths of a `use` tree, one leaf each. An empty group is a leaf with the segment `{}`,
/// so that `use sc_word::{};` is not taken for no mention at all.
fn flatten(tree: &UseTree, at: usize, prefix: &mut Vec<String>, out: &mut Vec<Leaf>) {
    match tree {
        UseTree::Path(p) => {
            prefix.push(norm(&p.ident));
            flatten(&p.tree, line(p.ident.span()), prefix, out);
            prefix.pop();
        }
        UseTree::Name(n) => {
            let mut segs = prefix.clone();
            segs.push(norm(&n.ident));
            out.push(Leaf {
                line: line(n.ident.span()),
                segs,
                glob: false,
            });
        }
        UseTree::Rename(r) => {
            let mut segs = prefix.clone();
            segs.push(norm(&r.ident));
            out.push(Leaf {
                line: line(r.ident.span()),
                segs,
                glob: false,
            });
        }
        UseTree::Glob(g) => out.push(Leaf {
            line: line(g.star_token.spans[0]),
            segs: prefix.clone(),
            glob: true,
        }),
        UseTree::Group(g) => {
            if g.items.is_empty() {
                let mut segs = prefix.clone();
                segs.push("{}".to_owned());
                out.push(Leaf {
                    line: at,
                    segs,
                    glob: false,
                });
            }
            for item in &g.items {
                flatten(item, at, prefix, out);
            }
        }
    }
}

impl Finder<'_> {
    fn push(&mut self, at: usize, message: &str) {
        self.out.push(format!("{}:{at}: {message}", self.shown));
    }

    /// Whether the group crate may name the workspace crate `name`.
    fn name_ok(&self, name: &str) -> bool {
        let iso = self.scope.iso;
        if iso.closed.iter().any(|c| c == self.scope.krate) {
            name == self.scope.krate
        } else {
            iso.in_group(name) || iso.nameable(self.scope.krate).contains(&name)
        }
    }

    /// A path whose first segment may name a workspace crate: the crate has to be one the
    /// group crate may use, and a crate with a path rule is reached by a listed path only.
    fn mention(&mut self, at: usize, segs: &[String], glob: bool) {
        let Some(first) = segs.first() else { return };
        let Some(krate) = self.scope.idents.get(first) else {
            return;
        };
        if !self.name_ok(krate) {
            self.push(
                at,
                &format!("`{first}` is not a crate that {} may use", self.scope.krate),
            );
        }
        let Some(rule) = self.scope.iso.paths.get(krate) else {
            return;
        };
        let rest = &segs[1..];
        if rest.is_empty() {
            self.push(
                at,
                &format!(
                    "`{first}` is used without a path, which hides the paths from the scan: {}",
                    rule.why
                ),
            );
            return;
        }
        let special = glob || rest.last().is_some_and(|l| l == "self");
        let allowed = !special
            && rule.allow.iter().any(|a| {
                let a: Vec<&str> = a.split("::").collect();
                a.len() <= rest.len() && a.iter().zip(rest).all(|(x, y)| x == y)
            });
        if !allowed {
            self.push(
                at,
                &format!(
                    "`{first}::{}{}` is not an allowed path of {krate} in {}: {}",
                    rest.join("::"),
                    if glob { "::*" } else { "" },
                    self.scope.krate,
                    rule.why
                ),
            );
        }
    }

    /// A file named by `#[path]`, `include!`, `include_str!` or `include_bytes!`.
    fn pulled_in(&mut self, at: usize, what: &str, lit: &LitStr) {
        let value = lit.value();
        if !stays_inside(self.rel, &value) {
            self.push(
                at,
                &format!("`{what}` names `{value}`, which leaves the crate"),
            );
        }
    }

    fn include(&mut self, at: usize, what: &str, tokens: &TokenStream) {
        match syn::parse2::<LitStr>(tokens.clone()) {
            Ok(lit) => self.pulled_in(at, &format!("{what}!"), &lit),
            Err(_) => self.push(
                at,
                &format!("`{what}!` has no plain string literal, so its path cannot be checked"),
            ),
        }
    }

    fn path_attribute(&mut self, nv: &MetaNameValue) {
        let at = line(nv.path.segments[0].ident.span());
        match &nv.value {
            Expr::Lit(ExprLit {
                lit: Lit::Str(lit), ..
            }) => self.pulled_in(at, "#[path]", lit),
            _ => self.push(
                at,
                "`#[path]` has no plain string literal, so its path cannot be checked",
            ),
        }
    }

    fn cfg_attr(&mut self, list: &MetaList) {
        let at = line(list.path.segments[0].ident.span());
        match Punctuated::<Meta, Token![,]>::parse_terminated.parse2(list.tokens.clone()) {
            // The first item is the condition; the others are attributes.
            Ok(items) => {
                for item in items.iter().skip(1) {
                    self.meta(item);
                }
            }
            Err(_) => self.push(
                at,
                "`cfg_attr` cannot be read, so its attributes are not checked",
            ),
        }
    }

    fn meta(&mut self, meta: &Meta) {
        match meta {
            Meta::Path(p) => self.visit_path(p),
            Meta::NameValue(nv) => {
                self.visit_path(&nv.path);
                if nv.path.is_ident("path") {
                    self.path_attribute(nv);
                }
                self.visit_expr(&nv.value);
            }
            Meta::List(list) => {
                self.visit_path(&list.path);
                self.tokens(list.tokens.clone());
                if list.path.is_ident("cfg_attr") {
                    self.cfg_attr(list);
                }
            }
        }
    }

    /// The tokens of a macro, a `macro_rules!` body or an attribute argument. Every identifier
    /// that names a workspace crate starts a path, read as a `use` tree from there to the end
    /// of the stream; a form that does not read is a bare mention, which a crate with a path
    /// rule fails.
    fn tokens(&mut self, stream: TokenStream) {
        let toks: Vec<TokenTree> = stream.into_iter().collect();
        for (i, tree) in toks.iter().enumerate() {
            match tree {
                TokenTree::Group(g) => self.tokens(g.stream()),
                TokenTree::Ident(id) => {
                    let name = norm(id);
                    if !self.scope.idents.contains_key(&name) {
                        continue;
                    }
                    let at = line(id.span());
                    let tail: TokenStream = toks[i..].iter().cloned().collect();
                    let read = |input: ParseStream| {
                        let tree: UseTree = input.parse()?;
                        let _rest: TokenStream = input.parse()?;
                        Ok(tree)
                    };
                    if let Ok(parsed) = read.parse2(tail) {
                        let mut leaves = Vec::new();
                        flatten(&parsed, at, &mut Vec::new(), &mut leaves);
                        for leaf in leaves {
                            self.mention(leaf.line, &leaf.segs, leaf.glob);
                        }
                    } else {
                        self.mention(at, &[name], false);
                    }
                }
                _ => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for Finder<'_> {
    fn visit_path(&mut self, p: &'ast syn::Path) {
        if let Some(first) = p.segments.first() {
            let segs: Vec<String> = p.segments.iter().map(|s| norm(&s.ident)).collect();
            self.mention(line(first.ident.span()), &segs, false);
        }
        syn::visit::visit_path(self, p);
    }

    fn visit_item_use(&mut self, i: &'ast syn::ItemUse) {
        for a in &i.attrs {
            self.visit_attribute(a);
        }
        let mut leaves = Vec::new();
        flatten(
            &i.tree,
            line(i.use_token.span),
            &mut Vec::new(),
            &mut leaves,
        );
        for leaf in leaves {
            self.mention(leaf.line, &leaf.segs, leaf.glob);
        }
    }

    fn visit_item_extern_crate(&mut self, i: &'ast syn::ItemExternCrate) {
        for a in &i.attrs {
            self.visit_attribute(a);
        }
        self.mention(line(i.ident.span()), &[norm(&i.ident)], false);
    }

    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        self.visit_path(&m.path);
        if let Some(last) = m.path.segments.last() {
            let name = last.ident.to_string();
            if matches!(name.as_str(), "include" | "include_str" | "include_bytes") {
                self.include(line(last.ident.span()), &name, &m.tokens);
            }
        }
        self.tokens(m.tokens.clone());
    }

    fn visit_attribute(&mut self, a: &'ast Attribute) {
        self.meta(&a.meta);
    }
}

/// The messages for one Rust file: `rel` is its path inside the crate, `shown` the name to
/// print. The messages are sorted and without repeats.
pub(super) fn scan_rust(scope: &Scope<'_>, rel: &Path, shown: &str, text: &str) -> Vec<String> {
    let file = match syn::parse_file(text) {
        Ok(f) => f,
        Err(e) => {
            return vec![format!(
                "{shown}:{}: cannot be parsed, so it cannot be scanned: {e}",
                line(e.span())
            )];
        }
    };
    let mut finder = Finder {
        scope,
        rel,
        shown,
        out: Vec::new(),
    };
    finder.visit_file(&file);
    let mut out = finder.out;
    out.sort();
    out.dedup();
    out
}

/// Every Rust file under `dir`, sorted, skipping `target`. A symbolic link anywhere is a
/// message: the scan does not follow it.
fn rust_files(dir: &Path, shown_dir: &str, files: &mut Vec<PathBuf>, out: &mut Vec<String>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let shown = format!("{shown_dir}/{name}");
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            out.push(format!("{shown}: cannot be read"));
            continue;
        };
        if meta.file_type().is_symlink() {
            out.push(format!(
                "{shown}: is a symbolic link, which the scan does not follow"
            ));
        } else if meta.is_dir() {
            if name != "target" {
                rust_files(&p, &shown, files, out);
            }
        } else if p.extension().is_some_and(|x| x == "rs") {
            files.push(p);
        }
    }
}

/// The messages for every Rust file under the directory `dir` of one group crate. `shown_dir`
/// is the name of the directory to print.
pub(super) fn scan_dir(scope: &Scope<'_>, dir: &Path, shown_dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut files = Vec::new();
    rust_files(dir, shown_dir, &mut files, &mut out);
    for file in files {
        let rel = file.strip_prefix(dir).unwrap_or(&file);
        let shown = format!("{shown_dir}/{}", rel.display());
        match std::fs::read_to_string(&file) {
            Ok(text) => out.extend(scan_rust(scope, rel, &shown, &text)),
            Err(e) => out.push(format!("{shown}: cannot be read: {e}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaves(src: &str) -> Vec<String> {
        let tree: UseTree = syn::parse_str(src).unwrap_or_else(|e| panic!("{src}: {e}"));
        let mut out = Vec::new();
        flatten(&tree, 1, &mut Vec::new(), &mut out);
        out.into_iter()
            .map(|l| format!("{}{}", l.segs.join("::"), if l.glob { "::*" } else { "" }))
            .collect()
    }

    #[test]
    fn use_trees_are_expanded_one_leaf_per_path() {
        assert_eq!(leaves("a::b"), ["a::b"]);
        assert_eq!(
            leaves("a::{b, c::{d, e as f}, g::*, self}"),
            ["a::b", "a::c::d", "a::c::e", "a::g::*", "a::self"]
        );
        assert_eq!(leaves("::a as b"), ["a"]);
        assert_eq!(leaves("{a as x, b}"), ["a", "b"]);
        assert_eq!(leaves("a::{}"), ["a::{}"]);
        assert_eq!(leaves("r#a::b"), ["a::b"]);
        assert_eq!(leaves("a::*"), ["a::*"]);
    }

    #[test]
    fn pulled_in_files_stay_inside() {
        let at = |rel: &str, lit: &str| stays_inside(Path::new(rel), lit);
        assert!(at("src/a.rs", "x.rs"));
        assert!(at("src/a.rs", "../data/x.tsv"));
        assert!(!at("src/a.rs", "../../x.rs"));
        assert!(!at("build.rs", "../x.rs"));
        assert!(!at("src/a.rs", "/etc/passwd"));
        assert!(at("src/deep/a.rs", "../x.rs"));
        assert!(!at("src/deep/a.rs", "../../../x.rs"));
    }
}
