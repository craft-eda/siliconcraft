//! The modules that a Verilog or `SystemVerilog` source defines, read from its text.
//!
//! The check of an adapter (`[[replace]]` of the overlay) needs the module names of the upstream
//! source and of the adapter, to see that the adapter defines each module of the source it
//! replaces exactly once. The text is read as the preprocessor and the lexer would for this one
//! purpose: comments are removed, `` `ifdef ``, `` `ifndef ``, `` `elsif ``, `` `else `` and
//! `` `endif `` select the lines with the defines of the variant, and the words `module` and
//! `macromodule` name a definition. The elaboration of the frontend is the authority on the
//! design; this reading only has to agree with it on the source files of the corpus.

use std::collections::BTreeSet;

/// The text of `src` without `//` and `/* */` comments. Line breaks stay, so the lines still
/// match the source. A comment marker inside a string is no comment.
fn strip_comments(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    let mut in_str = false;
    while i < b.len() {
        let c = b[i];
        if in_str {
            out.push(c as char);
            if c == b'\\' && i + 1 < b.len() {
                out.push(b[i + 1] as char);
                i += 1;
            } else if c == b'"' || c == b'\n' {
                in_str = false;
            }
            i += 1;
        } else if c == b'"' {
            in_str = true;
            out.push('"');
            i += 1;
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                if b[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i += 2;
        } else {
            // Bytes of a multi-byte character are copied one by one; none of them is ASCII.
            out.push(if c.is_ascii() { c as char } else { ' ' });
            i += 1;
        }
    }
    out
}

/// The names of the modules defined by `src`, in the order of the source, with the macros of
/// `defines` (names only) defined. A name is in the list once for each definition, so a module
/// defined twice shows twice.
///
/// # Errors
/// A conditional directive without its `` `endif ``, or an `` `endif `` or `` `else `` with no
/// `` `ifdef ``: the text cannot be read as one conditional structure.
pub(crate) fn defined_modules(
    src: &str,
    defines: &BTreeSet<String>,
) -> Result<Vec<String>, String> {
    // Per open conditional: whether its parent is active, whether a branch was taken and whether
    // the current branch is.
    struct Cond {
        parent: bool,
        taken: bool,
        active: bool,
    }
    let text = strip_comments(src);
    let mut stack: Vec<Cond> = Vec::new();
    let mut active = true;
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let l = line.trim();
        let mut words = l.split_whitespace();
        let first = words.next().unwrap_or("");
        let arg = words.next().unwrap_or("");
        match first {
            "`ifdef" | "`ifndef" => {
                let on = defines.contains(arg) == (first == "`ifdef");
                stack.push(Cond {
                    parent: active,
                    taken: on,
                    active: on,
                });
                active = active && on;
            }
            "`elsif" => {
                let c = stack
                    .last_mut()
                    .ok_or_else(|| format!("line {}: `elsif without `ifdef", n + 1))?;
                let on = !c.taken && defines.contains(arg);
                c.taken |= on;
                c.active = on;
                active = c.parent && on;
            }
            "`else" => {
                let c = stack
                    .last_mut()
                    .ok_or_else(|| format!("line {}: `else without `ifdef", n + 1))?;
                let on = !c.taken;
                c.taken = true;
                c.active = on;
                active = c.parent && on;
            }
            "`endif" => {
                let c = stack
                    .pop()
                    .ok_or_else(|| format!("line {}: `endif without `ifdef", n + 1))?;
                active = c.parent;
            }
            _ if active => {
                if let Some(name) = module_name(l) {
                    out.push(name);
                }
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("a conditional directive has no `endif".to_owned());
    }
    Ok(out)
}

/// The name of the module that the line `l` starts to define, if it does.
fn module_name(l: &str) -> Option<String> {
    let mut words = l
        .split(|c: char| c.is_whitespace() || c == '(' || c == '#' || c == ';')
        .filter(|w| !w.is_empty());
    let first = words.next()?;
    if first != "module" && first != "macromodule" {
        return None;
    }
    let mut name = words.next()?;
    if name == "automatic" || name == "static" {
        name = words.next()?;
    }
    let ok = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        && !name.starts_with(|c: char| c.is_ascii_digit());
    ok.then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defs(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn modules_are_named_once_for_each_definition() {
        let src = "module a (input x);\nendmodule\n  module b #(parameter P = 1)(\n);\nendmodule\nmodule a;\nendmodule\n";
        assert_eq!(defined_modules(src, &defs(&[])).unwrap(), ["a", "b", "a"]);
    }

    #[test]
    fn comments_strings_and_end_keywords_name_no_module() {
        let src = "// module x;\n/* module y;\nmodule z; */\nmodule m;\n  initial $display(\"module q; // not\");\nendmodule\nendmodule\n";
        assert_eq!(defined_modules(src, &defs(&[])).unwrap(), ["m"]);
        let src = "module automatic w;\nendmodule\nmacromodule v;\nendmodule\n";
        assert_eq!(defined_modules(src, &defs(&[])).unwrap(), ["w", "v"]);
    }

    #[test]
    fn the_defines_select_the_branch() {
        let src = "`ifndef SYNTHESIS\nmodule sim;\nendmodule\n`else\nmodule syn;\nendmodule\n`endif\n\
                   `ifdef A\nmodule a;\nendmodule\n`elsif B\nmodule b;\nendmodule\n`else\nmodule c;\nendmodule\n`endif\n";
        assert_eq!(
            defined_modules(src, &defs(&["SYNTHESIS"])).unwrap(),
            ["syn", "c"]
        );
        assert_eq!(defined_modules(src, &defs(&["B"])).unwrap(), ["sim", "b"]);
        assert_eq!(
            defined_modules(src, &defs(&["A", "B"])).unwrap(),
            ["sim", "a"]
        );
    }

    #[test]
    fn a_nested_branch_of_an_inactive_one_stays_inactive() {
        let src = "`ifdef OUT\n`ifndef IN\nmodule x;\nendmodule\n`else\nmodule y;\nendmodule\n`endif\n`endif\nmodule z;\nendmodule\n";
        assert_eq!(defined_modules(src, &defs(&["IN"])).unwrap(), ["z"]);
        assert_eq!(
            defined_modules(src, &defs(&["OUT", "IN"])).unwrap(),
            ["y", "z"]
        );
    }

    #[test]
    fn an_unbalanced_conditional_is_an_error() {
        let e = defined_modules("`ifdef A\nmodule a;\nendmodule\n", &defs(&[])).unwrap_err();
        assert_eq!(e, "a conditional directive has no `endif");
        let e = defined_modules("module a;\nendmodule\n`endif\n", &defs(&[])).unwrap_err();
        assert_eq!(e, "line 3: `endif without `ifdef");
        let e = defined_modules("`else\n", &defs(&[])).unwrap_err();
        assert_eq!(e, "line 1: `else without `ifdef");
    }
}
