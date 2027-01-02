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
//! Purpose: the scan keeps the equivalence crates from reusing producer code by accident. Every
//! route it knows is closed and fails closed; it is not a sandbox against hostile code.
//!
//! Cost: each file is parsed once and each token stream is read once, in place, so the scan is
//! linear in the size of the sources; a file that a crate pulls in is read once per crate.
//!
//! The scan reads code. Comments and string contents are not code and are not read.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use proc_macro2::{Delimiter, Spacing, Span, TokenStream, TokenTree};
use syn::parse::discouraged::Speculative;
use syn::parse::{ParseBuffer, ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::visit::Visit;
use syn::{
    Attribute, Expr, ExprLit, Lit, LitStr, Meta, MetaList, MetaNameValue, Token, UseTree,
    Visibility,
};

use super::Isolated;

/// What a scan knows: the group, the crate whose files it reads and the workspace crates.
pub(super) struct Scope<'a> {
    pub iso: &'a Isolated,
    /// The group crate whose files are scanned.
    pub krate: &'a str,
    /// The workspace crates by their Rust name: `craft_word` is `craft-word`.
    pub idents: &'a BTreeMap<String, String>,
    /// The directory of the crate and its name to print, when the files exist: the files that
    /// the sources pull in are then checked and scanned.
    dir: Option<(&'a Path, &'a str)>,
    /// The files pulled in so far (canonical paths), so that each is scanned once.
    seen: RefCell<BTreeSet<PathBuf>>,
}

impl<'a> Scope<'a> {
    pub fn new(iso: &'a Isolated, krate: &'a str, idents: &'a BTreeMap<String, String>) -> Self {
        Scope {
            iso,
            krate,
            idents,
            dir: None,
            seen: RefCell::new(BTreeSet::new()),
        }
    }

    pub fn in_dir(mut self, dir: &'a Path, shown_dir: &'a str) -> Self {
        self.dir = Some((dir, shown_dir));
        self
    }
}

/// What the token walk knows about where it is.
#[derive(Clone, Copy, Default)]
struct Ctx {
    /// Inside the brackets of an attribute.
    attr: bool,
    /// Inside a `use` or `extern crate` item (up to its `;`).
    use_item: bool,
    /// That item is `pub` (or `pub(in ..)`).
    pub_use: bool,
}

/// Whether the path is the single identifier `name`, also written `r#name`.
fn is_name(p: &syn::Path, name: &str) -> bool {
    p.leading_colon.is_none() && p.segments.len() == 1 && norm(&p.segments[0].ident) == name
}

const INCLUDES: [&str; 3] = ["include", "include_str", "include_bytes"];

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
    /// Inline modules entered (`mod m { .. }`): a `#[path]` there resolves from another base.
    inline_mods: usize,
    /// Inside a `macro_rules!` body: an include or `#[path]` there resolves from the call site.
    in_rules: bool,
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
/// so that `use craft_word::{};` is not taken for no mention at all.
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
        iso.nameable(self.scope.krate).contains(&name)
            || if iso.closed.contains_key(self.scope.krate) {
                name == self.scope.krate
            } else {
                iso.in_group(name)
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

    /// A file named by `#[path]`, `include!`, `include_str!` or `include_bytes!`: it must stay
    /// inside the crate, exist, be a regular file and no symbolic link. A file that is code
    /// (`code`) is scanned too, whatever its extension.
    fn pull(&mut self, at: usize, what: &str, value: &str, code: bool) {
        if !stays_inside(self.rel, value) {
            self.push(
                at,
                &format!("`{what}` names `{value}`, which leaves the crate"),
            );
            return;
        }
        let Some((dir, shown_dir)) = self.scope.dir else {
            return;
        };
        let base = dir
            .join(self.rel)
            .parent()
            .map_or_else(|| dir.to_path_buf(), Path::to_path_buf);
        let target = base.join(value);
        let meta = match std::fs::symlink_metadata(&target) {
            Ok(m) => m,
            Err(e) => {
                self.push(
                    at,
                    &format!("`{what}` names `{value}`, which cannot be read: {e}"),
                );
                return;
            }
        };
        if meta.file_type().is_symlink() {
            self.push(
                at,
                &format!("`{what}` names `{value}`, which is a symbolic link"),
            );
            return;
        }
        if !meta.is_file() {
            self.push(
                at,
                &format!("`{what}` names `{value}`, which is not a regular file"),
            );
            return;
        }
        let (Ok(real), Ok(root)) = (target.canonicalize(), dir.canonicalize()) else {
            self.push(
                at,
                &format!("`{what}` names `{value}`, which cannot be resolved"),
            );
            return;
        };
        let Ok(inner) = real.strip_prefix(&root) else {
            self.push(
                at,
                &format!("`{what}` names `{value}`, which leaves the crate"),
            );
            return;
        };
        if !code || !self.scope.seen.borrow_mut().insert(real.clone()) {
            return;
        }
        let shown = format!("{shown_dir}/{}", inner.display());
        match std::fs::read_to_string(&real) {
            Ok(text) => self.out.extend(scan_rust(self.scope, inner, &shown, &text)),
            Err(e) => self.out.push(format!("{shown}: cannot be read: {e}")),
        }
    }

    /// The argument of `include!`, `include_str!` or `include_bytes!` (the tokens inside the
    /// delimiters).
    fn include_call(&mut self, at: usize, name: &str, input: ParseStream) {
        if self.in_rules {
            self.push(
                at,
                &format!("`{name}!` inside a `macro_rules!` body resolves from the call site, so its path cannot be checked"),
            );
            return;
        }
        let fork = input.fork();
        match fork.parse::<LitStr>() {
            Ok(lit) if fork.is_empty() => {
                self.pull(at, &format!("{name}!"), &lit.value(), name == "include");
            }
            _ => self.push(
                at,
                &format!("`{name}!` has no plain string literal, so its path cannot be checked"),
            ),
        }
    }

    fn path_attribute(&mut self, nv: &MetaNameValue) {
        let at = line(nv.path.segments[0].ident.span());
        if self.inline_mods > 0 {
            self.push(
                at,
                "`#[path]` inside an inline module resolves from another base than the file, so it cannot be checked",
            );
            return;
        }
        match &nv.value {
            Expr::Lit(ExprLit {
                lit: Lit::Str(lit), ..
            }) => self.pull(at, "#[path]", &lit.value(), true),
            _ => self.push(
                at,
                "`#[path]` has no plain string literal, so its path cannot be checked",
            ),
        }
    }

    /// One path of a `use` tree or a token stream: the leaf may not name an `include` macro
    /// (a rename would hide the file from the scan), and the path is judged like any mention.
    fn leaf(&mut self, at: usize, segs: &[String], glob: bool) {
        if let Some(last) = segs.last()
            && !glob
            && INCLUDES.contains(&last.as_str())
        {
            self.push(
                at,
                &format!("`use` of `{last}`, which would hide the file it pulls in from the scan"),
            );
        }
        self.mention(at, segs, glob);
    }

    /// A `use` or `extern crate` that is visible outside the crate may not name a workspace
    /// crate outside the group: the group would pass it on.
    fn reexport(&mut self, vis: &Visibility, at: usize, first: &str) {
        let outside = match vis {
            Visibility::Public(_) => true,
            Visibility::Restricted(r) => {
                r.in_token.is_some()
                    && !r.path.segments.first().is_some_and(|s| {
                        matches!(s.ident.to_string().as_str(), "crate" | "self" | "super")
                    })
            }
            Visibility::Inherited => false,
        };
        if outside {
            self.reexport_outside(at, first);
        }
    }

    /// The re-export itself: `first` names a workspace crate outside the group.
    fn reexport_outside(&mut self, at: usize, first: &str) {
        let Some(krate) = self.scope.idents.get(first) else {
            return;
        };
        if !self.scope.iso.in_group(krate) {
            self.push(
                at,
                &format!(
                    "`{first}` is re-exported out of {}: the group would pass on a crate that it \
                     does not own",
                    self.scope.krate
                ),
            );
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
                if is_name(&nv.path, "path") {
                    self.path_attribute(nv);
                }
                self.visit_expr(&nv.value);
            }
            Meta::List(list) => {
                self.visit_path(&list.path);
                self.tokens(list.tokens.clone());
                if is_name(&list.path, "cfg_attr") {
                    self.cfg_attr(list);
                }
            }
        }
    }

    /// The tokens of a macro, a `macro_rules!` body or an attribute argument, read once in
    /// place. Every identifier that names a workspace crate starts a path, read as a `use`
    /// tree from there; a form that does not read is a bare mention, which a crate with a path
    /// rule fails. The other forms that hide a path are hits too: an `include` macro with an
    /// argument that is not a plain string literal inside the crate, the name of an `include`
    /// macro that is not called, a `path` attribute likewise, and a macro metavariable next to
    /// `::` (a path put together from pieces).
    fn tokens(&mut self, stream: TokenStream) {
        let _ = (|input: ParseStream| self.walk(input, Ctx::default())).parse2(stream);
    }

    fn walk(&mut self, input: &ParseBuffer, mut cx: Ctx) -> syn::Result<()> {
        let mut after_colons = false;
        let mut attr_next = false;
        // A path that starts with `$crate` stays in the crate: 1 after `$crate`, 2 after `::`
        // that follows, 3 after the identifier that follows that. A metavariable breaks it.
        let mut root: u8 = 0;
        let mut after_pub = false;
        let mut after_extern = false;
        let mut include: Option<(usize, String)> = None;
        while !input.is_empty() {
            let was_colons = std::mem::take(&mut after_colons);
            let was_attr = std::mem::take(&mut attr_next);
            let was_root = std::mem::take(&mut root);
            let was_pub = std::mem::take(&mut after_pub);
            let was_extern = std::mem::take(&mut after_extern);
            let pending = include.take();
            let cur = input.cursor();
            let inner = Ctx {
                attr: cx.attr || was_attr,
                ..cx
            };
            let restricted = was_pub && is_restricted(cur);
            if self.descend(input, inner, pending.as_ref())? {
                after_pub = was_pub && !restricted;
                continue;
            }
            if let Some((p, rest)) = cur.punct() {
                match p.as_char() {
                    ':' if p.spacing() == Spacing::Joint
                        && rest.punct().is_some_and(|(q, _)| q.as_char() == ':') =>
                    {
                        if !skip(input) || !skip(input) {
                            break;
                        }
                        if matches!(was_root, 1 | 3) {
                            root = 2;
                        } else {
                            after_colons = true;
                        }
                        continue;
                    }
                    '$' if rest.ident().is_some_and(|(id, _)| id == "crate") => {
                        if !skip(input) || !skip(input) {
                            break;
                        }
                        root = 1;
                        continue;
                    }
                    '$' => self.metavariable(line(p.span()), rest, was_colons, inner),
                    '#' => attr_next = true,
                    '!' => attr_next = was_attr,
                    ';' => {
                        cx = Ctx {
                            use_item: false,
                            pub_use: false,
                            ..cx
                        }
                    }
                    _ => {}
                }
                if !skip(input) {
                    break;
                }
                continue;
            }
            if let Some((id, rest)) = cur.ident() {
                let name = norm(&id);
                let at = line(id.span());
                if self.scope.idents.contains_key(&name) {
                    if self.crate_path(input, at, &name, cx) {
                        continue;
                    }
                    self.mention(at, &[name], false);
                } else if INCLUDES.contains(&name.as_str()) {
                    let bang = rest.punct().is_some_and(|(q, _)| q.as_char() == '!');
                    if bang {
                        if !skip(input) || !skip(input) {
                            break;
                        }
                        include = Some((at, name));
                        continue;
                    }
                    self.unnamed_include(at, &name);
                } else if name == "path"
                    && rest
                        .punct()
                        .is_some_and(|(q, _)| q.as_char() == '=' && q.spacing() == Spacing::Alone)
                {
                    if !skip(input) || !skip(input) {
                        break;
                    }
                    self.path_literal(input, at);
                    continue;
                } else {
                    (cx, after_pub, after_extern) = keyword(&name, cx, was_pub, was_extern);
                }
                root = if was_root == 2 { 3 } else { 0 };
            }
            if !skip(input) {
                break;
            }
        }
        Ok(())
    }

    /// A workspace crate name in a token stream: the use tree that starts there. False when it
    /// does not read (the caller then has a bare mention).
    fn crate_path(&mut self, input: &ParseBuffer, at: usize, _name: &str, cx: Ctx) -> bool {
        let fork = input.fork();
        let Ok(tree) = fork.parse::<UseTree>() else {
            return false;
        };
        input.advance_to(&fork);
        let mut leaves = Vec::new();
        flatten(&tree, at, &mut Vec::new(), &mut leaves);
        for l in leaves {
            if cx.use_item && cx.pub_use {
                self.reexport_outside(l.line, &l.segs[0]);
            }
            self.leaf(l.line, &l.segs, l.glob);
        }
        true
    }

    fn unnamed_include(&mut self, at: usize, name: &str) {
        self.push(
            at,
            &format!("`{name}` is named without a call, so the file it pulls in cannot be checked"),
        );
    }

    /// The value of `path = ` in a token stream.
    fn path_literal(&mut self, input: &ParseBuffer, at: usize) {
        let fork = input.fork();
        match fork.parse::<LitStr>() {
            Ok(lit) => {
                input.advance_to(&fork);
                if self.in_rules {
                    self.push(
                        at,
                        "`#[path]` inside a `macro_rules!` body resolves from the call site, so its path cannot be checked",
                    );
                } else {
                    self.pull(at, "#[path]", &lit.value(), true);
                }
            }
            Err(_) => self.push(
                at,
                "`#[path]` has no plain string literal, so its path cannot be checked",
            ),
        }
    }

    /// If the next token is a group, reads into it in place and reports it.
    fn descend(
        &mut self,
        input: &ParseBuffer,
        cx: Ctx,
        include: Option<&(usize, String)>,
    ) -> syn::Result<bool> {
        let cur = input.cursor();
        macro_rules! into {
            ($mac:ident) => {{
                let content;
                syn::$mac!(content in input);
                if let Some((at, name)) = include {
                    self.include_call(*at, name, &content);
                }
                self.walk(&content, cx)?;
                return Ok(true);
            }};
        }
        if cur.group(Delimiter::Parenthesis).is_some() {
            into!(parenthesized);
        }
        if cur.group(Delimiter::Brace).is_some() {
            into!(braced);
        }
        if cur.group(Delimiter::Bracket).is_some() {
            into!(bracketed);
        }
        Ok(false)
    }

    /// A macro metavariable (`$name` or `$( .. )`, not `$crate`). It is a hit next to `::`
    /// (a path put together from pieces), in a `use` or `extern crate` item, in an attribute
    /// (`#[$a]`, `#[$k = $v]`), and as a `:meta` fragment.
    fn metavariable(&mut self, at: usize, rest: syn::buffer::Cursor, after_colons: bool, cx: Ctx) {
        if cx.attr {
            self.push(
                at,
                "a macro metavariable in an attribute can put a `path` or `cfg_attr` together, which the scan cannot read",
            );
        }
        if cx.use_item {
            self.push(
                at,
                "a macro metavariable in a `use` or `extern crate` item puts a path together from pieces the scan cannot read",
            );
        }
        let next = if let Some((_, after)) = rest.ident() {
            if after.punct().is_some_and(|(c, r)| {
                c.as_char() == ':'
                    && c.spacing() == Spacing::Alone
                    && r.ident().is_some_and(|(f, _)| f == "meta")
            }) {
                self.push(
                    at,
                    "a `:meta` macro fragment can put an attribute together, which the scan cannot read",
                );
            }
            after
        } else if let Some((_, _, after)) = rest.group(Delimiter::Parenthesis) {
            after
        } else {
            return;
        };
        let before_colons = next.punct().is_some_and(|(p, r)| {
            p.as_char() == ':'
                && p.spacing() == Spacing::Joint
                && r.punct().is_some_and(|(q, _)| q.as_char() == ':')
        });
        if after_colons || before_colons {
            self.push(
                at,
                "a macro metavariable is next to `::`, which puts a path together from pieces the scan cannot read",
            );
        }
    }
}

/// The state after the identifier `name`: it starts a `use` or `extern crate` item, or is the
/// `pub` or `extern` of one.
fn keyword(name: &str, cx: Ctx, was_pub: bool, was_extern: bool) -> (Ctx, bool, bool) {
    match name {
        "use" => (
            Ctx {
                use_item: true,
                pub_use: was_pub,
                ..cx
            },
            false,
            false,
        ),
        "pub" => (cx, true, false),
        "extern" => (cx, false, true),
        "crate" if was_extern => (
            Ctx {
                use_item: true,
                pub_use: false,
                ..cx
            },
            false,
            false,
        ),
        _ => (cx, false, false),
    }
}

/// Whether the cursor is at `(crate)`, `(self)` or `(super)`: the rest of a restricted `pub`.
fn is_restricted(cur: syn::buffer::Cursor) -> bool {
    cur.group(Delimiter::Parenthesis)
        .and_then(|(c, _, _)| c.ident())
        .is_some_and(|(i, _)| matches!(i.to_string().as_str(), "crate" | "self" | "super"))
}

/// Moves over one token tree.
fn skip(input: &ParseBuffer) -> bool {
    input.parse::<TokenTree>().is_ok()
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
            if let Some(first) = leaf.segs.first() {
                self.reexport(&i.vis, leaf.line, first);
            }
            self.leaf(leaf.line, &leaf.segs, leaf.glob);
        }
    }

    fn visit_item_extern_crate(&mut self, i: &'ast syn::ItemExternCrate) {
        for a in &i.attrs {
            self.visit_attribute(a);
        }
        let name = norm(&i.ident);
        self.reexport(&i.vis, line(i.ident.span()), &name);
        self.mention(line(i.ident.span()), &[name], false);
    }

    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        self.visit_path(&m.path);
        if let Some(last) = m.path.segments.last() {
            let name = norm(&last.ident);
            if INCLUDES.contains(&name.as_str()) {
                let at = line(last.ident.span());
                let tokens = m.tokens.clone();
                let _ = (|input: ParseStream| {
                    self.include_call(at, &name, input);
                    // The rest of the stream is read below.
                    let _: TokenStream = input.parse()?;
                    Ok(())
                })
                .parse2(tokens);
            }
        }
        let rules = m
            .path
            .segments
            .last()
            .is_some_and(|l| norm(&l.ident) == "macro_rules");
        let before = self.in_rules;
        self.in_rules = before || rules;
        self.tokens(m.tokens.clone());
        self.in_rules = before;
    }

    fn visit_item_mod(&mut self, i: &'ast syn::ItemMod) {
        let inline = i.content.is_some();
        self.inline_mods += usize::from(inline);
        syn::visit::visit_item_mod(self, i);
        self.inline_mods -= usize::from(inline);
    }

    fn visit_item(&mut self, i: &'ast syn::Item) {
        if let syn::Item::Verbatim(ts) = i {
            self.tokens(ts.clone());
        }
        syn::visit::visit_item(self, i);
    }

    fn visit_foreign_item(&mut self, i: &'ast syn::ForeignItem) {
        if let syn::ForeignItem::Verbatim(ts) = i {
            self.tokens(ts.clone());
        }
        syn::visit::visit_foreign_item(self, i);
    }

    fn visit_trait_item(&mut self, i: &'ast syn::TraitItem) {
        if let syn::TraitItem::Verbatim(ts) = i {
            self.tokens(ts.clone());
        }
        syn::visit::visit_trait_item(self, i);
    }

    fn visit_impl_item(&mut self, i: &'ast syn::ImplItem) {
        if let syn::ImplItem::Verbatim(ts) = i {
            self.tokens(ts.clone());
        }
        syn::visit::visit_impl_item(self, i);
    }

    fn visit_expr(&mut self, i: &'ast Expr) {
        if let Expr::Verbatim(ts) = i {
            self.tokens(ts.clone());
        }
        syn::visit::visit_expr(self, i);
    }

    fn visit_pat(&mut self, i: &'ast syn::Pat) {
        if let syn::Pat::Verbatim(ts) = i {
            self.tokens(ts.clone());
        }
        syn::visit::visit_pat(self, i);
    }

    fn visit_type(&mut self, i: &'ast syn::Type) {
        if let syn::Type::Verbatim(ts) = i {
            self.tokens(ts.clone());
        }
        syn::visit::visit_type(self, i);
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
        inline_mods: 0,
        in_rules: false,
    };
    finder.visit_file(&file);
    let mut out = finder.out;
    out.sort();
    out.dedup();
    out
}

/// Every Rust file under `dir`, sorted. A `target` directory directly under the directory of the
/// crate (`top`) is a message. A symbolic link anywhere and an entry or a directory that cannot be read
/// are messages: the scan does not follow or skip them silently.
fn rust_files(
    dir: &Path,
    shown_dir: &str,
    top: bool,
    files: &mut Vec<PathBuf>,
    out: &mut Vec<String>,
) {
    let reader = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) => {
            out.push(format!("{shown_dir}: cannot be read: {e}"));
            return;
        }
    };
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in reader {
        match entry {
            Ok(e) => entries.push(e.path()),
            Err(e) => out.push(format!("{shown_dir}: an entry cannot be read: {e}")),
        }
    }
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
            if top && name == "target" {
                out.push(format!(
                    "{shown}: a directory named `target` in a group crate is not scanned; \
                     remove it or rename it"
                ));
            } else {
                rust_files(&p, &shown, false, files, out);
            }
        } else if p.extension().is_some_and(|x| x == "rs") {
            files.push(p);
        }
    }
}

/// The messages for the source file of a cargo target (`src_path`), read like a file that the
/// crate pulls in: whatever its extension and wherever the folder walk did not look. A path
/// outside the directory is another message and is not read.
pub(super) fn scan_target(
    scope: &Scope<'_>,
    dir: &Path,
    shown_dir: &str,
    src: &Path,
) -> Vec<String> {
    let (Ok(real), Ok(root)) = (src.canonicalize(), dir.canonicalize()) else {
        return vec![format!(
            "{shown_dir}: the target source {} cannot be read",
            src.display()
        )];
    };
    let Ok(inner) = real.strip_prefix(&root) else {
        return Vec::new();
    };
    let shown = format!("{shown_dir}/{}", inner.display());
    match std::fs::read_to_string(&real) {
        Ok(text) => scan_rust(scope, inner, &shown, &text),
        Err(e) => vec![format!("{shown}: cannot be read: {e}")],
    }
}

/// The messages for every Rust file under the directory `dir` of one group crate. `shown_dir`
/// is the name of the directory to print.
pub(super) fn scan_dir(scope: &Scope<'_>, dir: &Path, shown_dir: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut files = Vec::new();
    rust_files(dir, shown_dir, true, &mut files, &mut out);
    for file in files {
        let rel = file.strip_prefix(dir).unwrap_or(&file);
        let shown = format!("{shown_dir}/{}", rel.display());
        match std::fs::read_to_string(&file) {
            Ok(text) => out.extend(scan_rust(scope, rel, &shown, &text)),
            Err(e) => out.push(format!("{shown}: cannot be read: {e}")),
        }
    }
    out.sort();
    out.dedup();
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
        assert_eq!(leaves("a as b"), ["a"]);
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
