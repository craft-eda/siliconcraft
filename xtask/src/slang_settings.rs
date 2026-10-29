//! Checks that the page `design/equivalence-check/slang-settings.md` names every setting that the
//! slang worker applies: every member its request parser reads, every translate-off format,
//! every field the worker sets on a slang option bag and every severity setting.

#[cfg(test)]
mod tests {
    use std::fs;

    fn read(rel: &str) -> String {
        let path = crate::workspace_root().join(rel);
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
    }

    fn page() -> String {
        read("docs/site/src/content/docs/design/equivalence-check/slang-settings.md")
    }

    fn is_ident(c: char) -> bool {
        c.is_alphanumeric() || c == '_'
    }

    /// The occurrences of `needle` in `text` that do not continue an identifier, each with the
    /// text after it.
    fn occurrences<'a>(text: &'a str, needle: &str) -> Vec<&'a str> {
        let mut out = Vec::new();
        let mut from = 0;
        while let Some(at) = text[from..].find(needle) {
            let at = from + at;
            let before = text[..at].chars().next_back();
            if !before.is_some_and(is_ident) {
                out.push(&text[at + needle.len()..]);
            }
            from = at + needle.len();
        }
        out
    }

    fn ident_at(s: &str) -> String {
        s.chars().take_while(|c| is_ident(*c)).collect()
    }

    /// The first string literal of `s` if it is the next token after optional spaces.
    fn literal_at(s: &str) -> Option<String> {
        let s = s.trim_start().strip_prefix('"')?;
        Some(s[..s.find('"')?].to_string())
    }

    /// The members of the request that the parser reads, whatever the variable that holds the
    /// object: the first string literal of `need(obj, "x"`, `number(obj, "x"`,
    /// `strings(obj, "x"` and `files(obj, "x"`, and the literal of `.get("x")`.
    fn request_members(source: &str) -> Vec<String> {
        let mut names = Vec::new();
        for call in ["need(", "number(", "strings(", "files("] {
            for rest in occurrences(source, call) {
                if let Some((_, after)) = rest.split_once(',') {
                    names.extend(literal_at(after));
                }
            }
        }
        for line in source.lines() {
            let mut rest = line;
            while let Some((_, after)) = rest.split_once(".get(") {
                names.extend(literal_at(after));
                rest = after;
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// Where the page states the setting that the worker applies with `field` of an option bag.
    /// A field that is not here fails the test: state it on the page, then add it here.
    fn anchor(bag: &str, field: &str) -> Option<&'static str> {
        Some(match (bag, field) {
            ("pp" | "lo" | "po" | "co", "languageVersion") => "--std 1800-2023",
            ("pp", "predefines") => "-D SYNTHESIS=1",
            ("pp", "additionalIncludePaths") => "`include_dirs`",
            ("lo", "allowMacroTrailingSpace") => "trailing space",
            ("lo", "commentHandlers") => "--translate-off-format",
            ("co", "maxInstanceDepth") => "`max_hierarchy_depth`",
            ("co", "maxCheckerInstanceDepth") => "`max_checker_instance_depth`",
            ("co", "maxGenerateSteps") => "`max_generate_steps`",
            ("co", "maxConstexprDepth") => "`max_constexpr_depth`",
            ("co", "maxConstexprSteps") => "`max_constexpr_steps`",
            ("co", "maxConstantSize") => "`max_constant_size`",
            ("co", "maxDefParamSteps") => "`max_defparam_steps`",
            ("co", "maxDefParamBlocks") => "`max_defparam_blocks`",
            ("co", "maxInstanceArray") => "`max_instance_array`",
            ("co", "maxEnumValues") => "`max_enum_values`",
            ("co", "maxRecursiveClassSpecialization") => "`max_recursive_class_specialization`",
            ("co", "errorLimit") => "`error_limit`",
            ("co", "topModules") => "`--top <name>`",
            ("co", "paramOverrides") => "`-G NAME=VALUE`",
            ("co", "defaultTimeScale") => "--timescale",
            _ => return None,
        })
    }

    /// Where the page states a compilation flag that the worker sets by name. `flag` is the
    /// loop over the flags of `--compat vcs`.
    fn flag_anchor(name: &str) -> Option<&'static str> {
        Some(match name {
            "IgnoreUnknownModules" => "--ignore-unknown-modules",
            "AllowUseBeforeDeclare" => "--allow-use-before-declare",
            "flag" => "--compat vcs",
            _ => return None,
        })
    }

    /// Every setting of `main.cpp` and `emit.cpp` must be on the page.
    fn check(main: &str, emit: &str, page: &str) -> Result<(), String> {
        let need = |text: &str, why: &str| {
            if page.contains(text) {
                Ok(())
            } else {
                Err(format!("slang-settings.md has no `{text}` for {why}"))
            }
        };
        // Fields set on the option bags of slang, and the bags set.
        for bag in ["co", "pp", "lo", "po"] {
            for rest in occurrences(main, &format!("{bag}.")) {
                let field = ident_at(rest);
                let after = rest[field.len()..].trim_start();
                let sets = after.starts_with("= ")
                    || after.starts_with("|=")
                    || after.starts_with('[')
                    || [".push_back(", ".emplace(", ".emplace_back(", ".insert("]
                        .iter()
                        .any(|c| after.starts_with(c));
                if !sets || field.is_empty() {
                    continue;
                }
                if field == "flags" {
                    let value = after.trim_start_matches("|=").trim();
                    let name = value
                        .split(|c: char| !is_ident(c) && c != ':')
                        .next()
                        .and_then(|p| p.rsplit("::").next())
                        .unwrap_or("");
                    let anchor =
                        flag_anchor(name).ok_or(format!("`{bag}.flags |= {name}` has no row"))?;
                    need(anchor, &format!("`{bag}.flags |= {name}`"))?;
                    continue;
                }
                let anchor = anchor(bag, &field)
                    .ok_or(format!("`{bag}.{field}` is set by main.cpp and has no row"))?;
                need(anchor, &format!("`{bag}.{field}`"))?;
            }
        }
        for rest in occurrences(main, "bag.set(") {
            let bag = ident_at(rest);
            if !["pp", "lo", "po", "co"].contains(&bag.as_str()) {
                return Err(format!(
                    "main.cpp sets the option bag `{bag}`, which is unchecked"
                ));
            }
        }
        // Source manager settings: both change how files are found, not the design.
        if main.contains("setIncDirFirst(") {
            need("searched first", "setIncDirFirst")?;
        }
        if main.contains("setDisableProximatePaths(") {
            need("under logical paths", "setDisableProximatePaths")?;
        }
        // Analysis and severities in emit.cpp.
        if emit.contains("analysis::") || main.contains("analysis::") {
            return Err("the worker runs an analysis; the page says it is off".into());
        }
        need("--disable-analysis", "analysis")?;
        for forbidden in ["setBaselineSeverity", "setSeverity", "setWarningOptions"] {
            if emit.contains(forbidden) || main.contains(forbidden) {
                return Err(format!("the worker sets severities with `{forbidden}`"));
            }
        }
        let configure = emit.matches("configureDiagnostics(").count();
        if configure != 1 {
            return Err(format!(
                "emit.cpp calls configureDiagnostics {configure} times, not 1"
            ));
        }
        need("configureDiagnostics", "the severities of compat vcs")?;
        for rest in occurrences(emit, "d.code == diag::") {
            let code = ident_at(rest);
            match code.as_str() {
                "Redefinition" | "RedefinitionDifferentType" => {
                    need(&code, "a diagnostic that the worker makes an error")?;
                }
                "CouldNotOpenIncludeFile" => need("leaves the bundle", "the include errors")?,
                other => {
                    return Err(format!(
                        "emit.cpp treats `diag::{other}` apart and has no row"
                    ));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn slang_settings_page_has_every_worker_option() {
        let request = read("workers/slang/src/request.cpp");
        let main = read("workers/slang/src/main.cpp");
        let emit = read("workers/slang/src/emit.cpp");
        let page = page();

        // The parser reads 7 members of the bundle (`unit`, `sources`, `headers`,
        // `include_dirs`, `defines`, `top`, `params`), 5 options and 12 limits. Not counted:
        // the envelope (`format`, `version`), the two containers (`options`, `limits`) and the
        // members of the entries of `sources`, `headers`, `defines` and `params`, which the
        // rows of those four describe.
        let mut members = request_members(&request);
        members.retain(|n| {
            ![
                "format", "version", "options", "limits", "path", "text", "name", "value",
            ]
            .contains(&n.as_str())
        });
        assert_eq!(members.len(), 24, "the request members are {members:?}");
        for m in &members {
            assert!(
                page.contains(&format!("| `{m}` |")),
                "the request member `{m}` has no row in slang-settings.md"
            );
        }

        // The six translate-off formats of `kTranslateOff`.
        let table = main
            .split("kTranslateOff[][3] = {")
            .nth(1)
            .and_then(|s| s.split("};").next())
            .expect("the kTranslateOff table");
        let mut formats = 0;
        for line in table.lines().filter(|l| l.contains('{')) {
            let words: Vec<&str> = line.split('"').skip(1).step_by(2).collect();
            assert_eq!(words.len(), 3, "{line}");
            let flag = format!("--translate-off-format {}", words.join(","));
            assert!(page.contains(&flag), "no row for `{flag}`");
            formats += 1;
        }
        assert_eq!(formats, 6, "the worker has six translate-off formats");

        // The default flag of `CompilationOptions` that the worker keeps: nothing may replace
        // the flags.
        assert!(
            !main.contains("co.flags = "),
            "main.cpp replaces the default flags"
        );
        assert!(page.contains("--allow-toplevel-iface-ports"));

        if let Err(e) = check(&main, &emit, &page) {
            panic!("{e}");
        }
    }

    #[test]
    fn slang_settings_check_sees_a_new_setting() {
        let main = read("workers/slang/src/main.cpp");
        let emit = read("workers/slang/src/emit.cpp");
        let page = page();
        // The real files pass.
        assert_eq!(check(&main, &emit, &page), Ok(()));
        // A new field, a new flag, a new bag and a new severity setting each fail.
        let with_field = main.replace("bag.set(co);", "co.newField = 1;\n    bag.set(co);");
        assert_ne!(with_field, main);
        let e = check(&with_field, &emit, &page).unwrap_err();
        assert!(e.contains("co.newField"), "{e}");
        let with_flag = main.replace(
            "bag.set(co);",
            "co.flags |= ast::CompilationFlags::NewFlag;\n    bag.set(co);",
        );
        let e = check(&with_flag, &emit, &page).unwrap_err();
        assert!(e.contains("NewFlag"), "{e}");
        let with_bag = main.replace("bag.set(co);", "bag.set(other);");
        let e = check(&with_bag, &emit, &page).unwrap_err();
        assert!(e.contains("other"), "{e}");
        let with_sev = emit.replace(
            "compat.configureDiagnostics(engine);",
            "compat.configureDiagnostics(engine);\n engine.setBaselineSeverity(a, b);",
        );
        let e = check(&main, &with_sev, &page).unwrap_err();
        assert!(e.contains("setBaselineSeverity"), "{e}");
        // A page without the anchor of a field fails.
        let no_row = page.replace("`max_enum_values`", "`x`");
        let e = check(&main, &emit, &no_row).unwrap_err();
        assert!(e.contains("max_enum_values"), "{e}");
    }
}
