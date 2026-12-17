//! Name check: no library or tool code joins or splits an instance path with a literal `/`.
//!
//! Instance paths are built and split only through `sc_core::hier_name` (`HierPath`, `split`,
//! `split_leaf`, `join`, `push_join`, `is_sep`, `has_sep`, `object`, ...), so a producer and a
//! consumer cannot disagree about the separator. The scan reads the non-test Rust sources of
//! `crates/*/src` on the syntax tree and reports every site where a literal `/` (a character,
//! a byte or a string) is
//!
//! - an argument of a method or function call, or an element of an array;
//! - an operand of `==`, `!=`, `+` or `+=`, or a match pattern;
//! - the value of a const or static;
//! - an argument of a macro, or, in a format string, next to a placeholder (`{a}/{b}`, `{a}/x`);
//!   a macro whose tokens are no expressions is scanned token by token.
//!
//! A file whose `/` is no instance path is listed in `xtask/data/names-allow.toml` with the
//! kind (file-system path, URL, step name, the syntax of a named format, or not a path), the exact number of
//! sites and the reason. One more site, or one fewer, fails, so a new join in an allowed file is
//! found. The module of `hier_name` is exempt. An entry that allows nothing is an error.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use syn::visit::Visit;

/// The allow list.
const ALLOW: &str = "xtask/data/names-allow.toml";
/// The one module that may spell the separator.
const HOME: &str = "crates/sc-core/src/hier_name.rs";

#[derive(Debug, Deserialize)]
struct Allow {
    /// The file, relative to the repository root.
    path: String,
    /// One of `file-system path`, `url`, `step name`, `text syntax` or `not a path`. A `text
    /// syntax` entry names in its reason the format whose syntax has the `/`; `not a path` is a
    /// false positive of the scan, such as a fraction `n/d`.
    kind: String,
    /// How many sites the file has: one more or one fewer fails.
    count: usize,
    reason: String,
}

#[derive(Debug, Deserialize)]
struct AllowFile {
    #[serde(default)]
    allow: Vec<Allow>,
}

/// The kinds an entry may have.
const KINDS: [&str; 5] = [
    "file-system path",
    "url",
    "step name",
    "text syntax",
    "not a path",
];

/// One site: a line and what it does.
#[derive(Debug, PartialEq, Eq)]
struct Site {
    line: usize,
    what: String,
}

#[derive(Default)]
struct Scan {
    sites: Vec<Site>,
}

/// Whether the literal is `/` as a character, a byte or a string.
fn slash_lit(l: &syn::Lit) -> bool {
    match l {
        syn::Lit::Char(c) => c.value() == '/',
        syn::Lit::Byte(b) => b.value() == b'/',
        syn::Lit::Str(s) => s.value() == "/",
        syn::Lit::ByteStr(s) => s.value() == b"/",
        _ => false,
    }
}

fn is_slash(e: &syn::Expr) -> bool {
    match e {
        syn::Expr::Lit(l) => slash_lit(&l.lit),
        syn::Expr::Reference(r) => is_slash(&r.expr),
        syn::Expr::Paren(p) => is_slash(&p.expr),
        _ => false,
    }
}

/// Whether the format string puts a `/` next to a placeholder.
fn joins(fmt: &str) -> bool {
    fmt.contains("}/") || fmt.contains("/{")
}

/// The text of a literal token that is `/` or joins with one, for a macro that does not parse.
fn token_site(tokens: proc_macro2::TokenStream, out: &mut Vec<(proc_macro2::Span, &'static str)>) {
    for t in tokens {
        match t {
            proc_macro2::TokenTree::Group(g) => token_site(g.stream(), out),
            proc_macro2::TokenTree::Literal(l) => {
                let text = l.to_string();
                if matches!(text.as_str(), "'/'" | "\"/\"" | "b'/'" | "b\"/\"") {
                    out.push((l.span(), "a `/` in a macro"));
                } else if text.starts_with('"') && joins(&text) {
                    out.push((l.span(), "a format string that joins with `/`"));
                }
            }
            _ => {}
        }
    }
}

impl Scan {
    fn add(&mut self, span: proc_macro2::Span, what: &str) {
        self.sites.push(Site {
            line: span.start().line,
            what: what.to_owned(),
        });
    }
}

impl<'ast> Visit<'ast> for Scan {
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        if !crate::layers::is_test_attrs(&m.attrs) {
            syn::visit::visit_item_mod(self, m);
        }
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        if !crate::layers::is_test_attrs(&f.attrs) {
            syn::visit::visit_item_fn(self, f);
        }
    }

    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        if !crate::layers::is_test_attrs(&i.attrs) {
            syn::visit::visit_item_impl(self, i);
        }
    }

    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        if !crate::layers::is_test_attrs(&f.attrs) {
            syn::visit::visit_impl_item_fn(self, f);
        }
    }

    fn visit_item_const(&mut self, c: &'ast syn::ItemConst) {
        if is_slash(&c.expr) {
            self.add(c.ident.span(), "a const that holds `/`");
        }
        syn::visit::visit_item_const(self, c);
    }

    fn visit_item_static(&mut self, c: &'ast syn::ItemStatic) {
        if is_slash(&c.expr) {
            self.add(c.ident.span(), "a static that holds `/`");
        }
        syn::visit::visit_item_static(self, c);
    }

    fn visit_expr_method_call(&mut self, c: &'ast syn::ExprMethodCall) {
        if c.args.iter().any(is_slash) {
            self.add(c.method.span(), &format!("`.{}` with a `/`", c.method));
        }
        syn::visit::visit_expr_method_call(self, c);
    }

    fn visit_expr_call(&mut self, c: &'ast syn::ExprCall) {
        if c.args.iter().any(is_slash) {
            self.add(
                syn::spanned::Spanned::span(&c.func),
                "a call with a `/` argument",
            );
        }
        syn::visit::visit_expr_call(self, c);
    }

    fn visit_expr_array(&mut self, a: &'ast syn::ExprArray) {
        if a.elems.iter().any(is_slash) {
            self.add(a.bracket_token.span.open(), "an array with a `/`");
        }
        syn::visit::visit_expr_array(self, a);
    }

    fn visit_expr_binary(&mut self, b: &'ast syn::ExprBinary) {
        if matches!(
            b.op,
            syn::BinOp::Eq(_) | syn::BinOp::Ne(_) | syn::BinOp::Add(_) | syn::BinOp::AddAssign(_)
        ) && (is_slash(&b.left) || is_slash(&b.right))
        {
            self.add(syn::spanned::Spanned::span(&b.op), "an operator with a `/`");
        }
        syn::visit::visit_expr_binary(self, b);
    }

    fn visit_pat(&mut self, p: &'ast syn::Pat) {
        if let syn::Pat::Lit(l) = p
            && slash_lit(&l.lit)
        {
            self.add(syn::spanned::Spanned::span(p), "a pattern with a `/`");
        }
        syn::visit::visit_pat(self, p);
    }

    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        use syn::parse::Parser as _;
        let parse = syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
        if let Ok(args) = parse.parse2(m.tokens.clone()) {
            for a in &args {
                if let syn::Expr::Lit(l) = a {
                    if let syn::Lit::Str(s) = &l.lit
                        && joins(&s.value())
                    {
                        self.add(s.span(), "a format string that joins with `/`");
                    } else if slash_lit(&l.lit) {
                        self.add(syn::spanned::Spanned::span(l), "a `/` in a macro");
                    }
                }
                self.visit_expr(a);
            }
        } else {
            let mut found = Vec::new();
            token_site(m.tokens.clone(), &mut found);
            for (span, what) in found {
                self.add(span, what);
            }
        }
    }
}

/// The sites of one source text. An error when it does not parse.
fn scan_text(text: &str) -> Result<Vec<Site>> {
    let file = syn::parse_file(text).map_err(|e| anyhow::anyhow!("{e}"))?;
    if crate::layers::is_test_attrs(&file.attrs) {
        return Ok(Vec::new());
    }
    let mut s = Scan::default();
    s.visit_file(&file);
    Ok(s.sites)
}

/// Whether the file is test code: a test folder or a test module file.
fn is_test_file(rel: &str) -> bool {
    rel.split('/')
        .any(|c| matches!(c, "tests" | "benches" | "examples" | "testing"))
        || rel.ends_with("/tests.rs")
        || rel.ends_with("/testing.rs")
        || rel.ends_with("_tests.rs")
}

fn source_files(root: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut krates: Vec<_> = std::fs::read_dir(root.join("crates"))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    krates.sort();
    for k in krates {
        let mut files = Vec::new();
        crate::ratchet::rust_files(&k.join("src"), &mut files);
        for f in files {
            let rel = f
                .strip_prefix(root)
                .unwrap_or(&f)
                .to_string_lossy()
                .replace('\\', "/");
            if rel != HOME && !is_test_file(&rel) {
                out.push(rel);
            }
        }
    }
    Ok(out)
}

/// The findings for the sources of `files` (relative paths under `root`) against `allow`.
fn findings(root: &Path, files: &[String], allow: &[Allow]) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut used: BTreeMap<&str, (usize, bool)> = allow
        .iter()
        .map(|a| (a.path.as_str(), (a.count, false)))
        .collect();
    for a in allow {
        if !KINDS.contains(&a.kind.as_str()) {
            out.push(format!(
                "{ALLOW}: `{}` has the kind `{}`, want one of {KINDS:?}",
                a.path, a.kind
            ));
        }
        if a.reason.trim().is_empty() {
            out.push(format!("{ALLOW}: `{}` has no reason", a.path));
        }
    }
    for rel in files {
        let text =
            std::fs::read_to_string(root.join(rel)).with_context(|| format!("read {rel}"))?;
        if !text.contains('/') {
            continue;
        }
        let sites = scan_text(&text).with_context(|| format!("parse {rel}"))?;
        if let Some((n, u)) = used.get_mut(rel.as_str()) {
            *u = true;
            if sites.len() != *n {
                let lines: Vec<String> = sites.iter().map(|s| s.line.to_string()).collect();
                out.push(format!(
                    "{rel}: {} site(s) at line(s) {}, {ALLOW} allows {n}; move the new ones to sc_core::hier_name or set the count",
                    sites.len(),
                    lines.join(", ")
                ));
            }
            continue;
        }
        for s in sites {
            out.push(format!(
                "{rel}:{}: {}; build and split instance paths with sc_core::hier_name, or list the file in {ALLOW} when it is no instance path",
                s.line, s.what
            ));
        }
    }
    for (path, (_, hit)) in used {
        if !hit {
            out.push(format!(
                "{ALLOW}: `{path}` has no site that needs an entry; delete it"
            ));
        }
    }
    Ok(out)
}

/// Runs the check on the repository at `root`.
pub fn check(root: &Path) -> Result<()> {
    let text = std::fs::read_to_string(root.join(ALLOW))
        .with_context(|| format!("cannot read {ALLOW}"))?;
    let allow: AllowFile = toml::from_str(&text).with_context(|| format!("invalid {ALLOW}"))?;
    let files = source_files(root)?;
    let found = findings(root, &files, &allow.allow)?;
    for f in &found {
        eprintln!("names: {f}");
    }
    if !found.is_empty() {
        bail!(
            "{} instance path join or split outside hier_name",
            found.len()
        );
    }
    eprintln!("names: ok ({} files)", files.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sites(src: &str) -> Vec<(usize, String)> {
        scan_text(src)
            .unwrap()
            .into_iter()
            .map(|s| (s.line, s.what))
            .collect()
    }

    fn lines(src: &str) -> Vec<usize> {
        sites(src).iter().map(|s| s.0).collect()
    }

    #[test]
    fn a_split_join_and_format_with_a_slash_are_found() {
        let src = "fn f(p: &str, q: &str) {\n\
                   let _ = p.split('/');\n\
                   let _ = p.rsplit_once(\"/\");\n\
                   let _ = [p, q].join(\"/\");\n\
                   let _ = format!(\"{p}/{q}\");\n\
                   let _ = p.rfind(['/', '.']);\n\
                   let _ = p.chars().any(|c| c == '/');\n\
                   }\n";
        assert_eq!(lines(src), [2, 3, 4, 5, 6, 7]);
    }

    /// One case for each way a `/` can hide from the first version of the scan.
    #[test]
    fn the_forms_that_once_hid_a_slash_are_found() {
        let cases: [(&str, &str); 11] = [
            ("a byte literal", "fn f(b: u8) -> bool { b == b'/' }"),
            ("a call argument", "fn f(t: &str) { g(t, '/'); }"),
            ("a call argument", "fn f(t: &str) { g(t, \"/\"); }"),
            (
                "a match pattern",
                "fn f(c: char) -> u8 { match c { '/' => 1, _ => 0 } }",
            ),
            (
                "an operator",
                "fn f(a: &str) -> String { a.to_owned() + \"/\" }",
            ),
            ("an operator", "fn f(a: &mut String) { *a += \"/\"; }"),
            (
                "an array",
                "fn f(a: &str, b: &str) -> String { [a, \"/\", b].concat() }",
            ),
            (
                "a format string",
                "fn f(a: &str) -> String { format!(\"{a}/x\") }",
            ),
            (
                "a format string",
                "fn f(a: &str) -> String { format!(\"x/{a}\") }",
            ),
            (
                "a macro",
                "fn f() -> &'static str { concat!(\"a\", \"/\") }",
            ),
            ("a const", "const SEP: char = '/';"),
        ];
        for (what, src) in cases {
            let got = sites(src);
            assert_eq!(got.len(), 1, "{what}: {src}: {got:?}");
        }
    }

    #[test]
    fn a_macro_that_does_not_parse_as_expressions_is_scanned_by_tokens() {
        let src = "fn f() { m! { a => '/', b => \"{x}/{y}\" } }";
        let got = sites(src);
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[0].1.contains("in a macro"), "{got:?}");
        assert!(got[1].1.contains("joins"), "{got:?}");
    }

    #[test]
    fn other_uses_of_a_slash_pass() {
        let src = "fn f(p: &str) {\n\
                   let _ = p.split(',');\n\
                   let _ = p.contains(\"//\");\n\
                   let _ = format!(\"{p} / {p}\");\n\
                   }\n";
        assert_eq!(sites(src), []);
    }

    #[test]
    fn test_code_is_skipped() {
        let src = "#[cfg(test)]\nmod tests { fn f(p: &str) { let _ = p.split('/'); } }\n\
                   #[test]\nfn g() { let _ = \"a/b\".split('/'); }\n";
        assert_eq!(sites(src), []);
    }

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (f, t) in files {
            let p = dir.path().join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        dir
    }

    fn allow(path: &str, count: usize) -> Allow {
        Allow {
            path: path.to_owned(),
            kind: "url".to_owned(),
            count,
            reason: "a url".to_owned(),
        }
    }

    const ONE: &str = "pub fn f(a: &str, b: &str) -> String { format!(\"{a}/{b}\") }\n";

    /// The fixture of the check: a source that joins an instance path by hand must fail.
    #[test]
    fn the_fixture_fails_and_the_allow_list_clears_it() {
        let d = tree(&[("crates/c/src/lib.rs", ONE)]);
        let files = vec!["crates/c/src/lib.rs".to_owned()];
        let got = findings(d.path(), &files, &[]).unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].starts_with("crates/c/src/lib.rs:1:"), "{got:?}");
        assert!(got[0].contains("joins with `/`"), "{got:?}");
        let cleared = findings(d.path(), &files, &[allow("crates/c/src/lib.rs", 1)]).unwrap();
        assert_eq!(cleared, Vec::<String>::new());
    }

    #[test]
    fn one_more_site_in_an_allowed_file_fails() {
        let two = format!("{ONE}pub fn g(p: &str) -> bool {{ p.starts_with('/') }}\n");
        let d = tree(&[("crates/c/src/lib.rs", &two)]);
        let files = vec!["crates/c/src/lib.rs".to_owned()];
        let got = findings(d.path(), &files, &[allow("crates/c/src/lib.rs", 1)]).unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].contains("2 site(s) at line(s) 1, 2"), "{got:?}");
        assert!(got[0].contains("allows 1"), "{got:?}");
        let fewer = findings(d.path(), &files, &[allow("crates/c/src/lib.rs", 3)]).unwrap();
        assert_eq!(fewer.len(), 1, "{fewer:?}");
    }

    #[test]
    fn a_stale_or_unexplained_entry_fails() {
        let d = tree(&[("crates/c/src/lib.rs", "pub fn f() {}\n")]);
        let files = vec!["crates/c/src/lib.rs".to_owned()];
        let got = findings(d.path(), &files, &[allow("crates/c/src/lib.rs", 1)]).unwrap();
        assert_eq!(got.len(), 1);
        assert!(
            got[0].contains("has no site that needs an entry"),
            "{got:?}"
        );
        let mut bad = allow("crates/c/src/lib.rs", 1);
        bad.kind = "display text".to_owned();
        let got = findings(d.path(), &files, &[bad]).unwrap();
        assert!(
            got.iter()
                .any(|g| g.contains("has the kind `display text`")),
            "{got:?}"
        );
    }

    #[test]
    fn the_workspace_has_no_instance_path_join_outside_hier_name() {
        check(&crate::workspace_root()).unwrap();
    }
}
