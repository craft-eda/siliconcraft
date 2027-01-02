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
                "Redefinition" | "RedefinitionDifferentType" | "RangeSelectReversed" => {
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

    /// The slang commit that `WNO_ERROR` was read from. A new pin fails `check_pin` until the
    /// table is read again from `CompatSettings.cpp` and `scripts/diagnostics.txt`.
    const TABLE_COMMIT: &str = "42710c788ce76cd08ce2080773e0b8286c428a05";

    /// The driver options of the diagnostics that the driver makes errors in the default
    /// compat mode and the worker leaves as warnings. The table was copied by hand from
    /// `CompatSettings.cpp` and `scripts/diagnostics.txt` of slang 12.1 (`TABLE_COMMIT`).
    /// `Redefinition`, `RedefinitionDifferentType` and `RangeSelectReversed` are errors in the
    /// worker too and are not listed.
    const WNO_ERROR: [&str; 38] = [
        "bad-procedural-force",
        "nonstandard-bare-assoc-pattern",
        "cannot-index-scalar",
        "clockvar-target-assign",
        "string-int-concat",
        "cross-ident-in-binsof",
        "literal-leading-underscore",
        "dpi-pure-task",
        "duplicate-definition",
        "dynamic-non-procedural",
        "foreach-call-expr",
        "format-empty-arg",
        "format-too-many-args",
        "implicit-port-type-mismatch",
        "index-oob",
        "initializer-required",
        "member-impl-not-found",
        "misplaced-trailing-separator",
        "mixed-var-assigns",
        "multiple-always-assigns",
        "multiple-cont-assigns",
        "nonstandard-constraint-block",
        "nonstandard-hierarchical-cross",
        "nonstandard-inside",
        "nonstandard-string-concat",
        "package-import-in-class",
        "undefined-param-override",
        "qualifiers-on-out-of-block",
        "range-oob",
        "range-width-oob",
        "ref-arg-automatic",
        "ref-arg-in-fork-join",
        "nested-solve-before",
        "specify-condition-expr",
        "split-distweight-op",
        "string-in-constraint",
        "unknown-sys-name",
        "virtual-arg-name-mismatch",
    ];

    /// Fails unless the slang pin of `nix/slang.json` is the commit of `WNO_ERROR`.
    fn check_pin(slang_pin: &str) -> Result<(), String> {
        if slang_pin.contains(&format!("\"rev\": \"{TABLE_COMMIT}\"")) {
            Ok(())
        } else {
            Err(format!(
                "nix/slang.json does not pin slang {TABLE_COMMIT}: read WNO_ERROR again for the new pin"
            ))
        }
    }

    /// The cells of `page` that are exactly one code span, in the first column of a table row.
    fn first_cells(page: &str) -> Vec<String> {
        page.lines()
            .filter_map(|l| l.strip_prefix("| `"))
            .filter_map(|l| l.split_once("` |").map(|(c, _)| c.to_string()))
            .collect()
    }

    /// The code spans of the row after the header "Driver options".
    fn wno_error_names(page: &str) -> Vec<String> {
        let row = page
            .lines()
            .map(str::trim_start)
            .skip_while(|l| *l != "| Driver options |")
            .nth(2)
            .unwrap_or("");
        row.split('`')
            .skip(1)
            .step_by(2)
            .map(String::from)
            .collect()
    }

    /// The rows of the page against what the worker reads: both ways.
    fn check_rows(request: &str, bundle_rs: &str, page: &str) -> Result<(), String> {
        // The parser reads 7 members of the bundle (`unit`, `sources`, `headers`,
        // `include_dirs`, `defines`, `top`, `params`), 4 options, 12 limits and 6 settings.
        // Not counted: the envelope (`format`, `version`), the three containers (`options`,
        // `limits`, `settings`) and the members of the entries of `sources`, `headers`,
        // `defines` and `params`, which the rows of those four describe.
        let mut members = request_members(request);
        members.retain(|n| {
            ![
                "format", "version", "options", "limits", "settings", "path", "text", "name",
                "value",
            ]
            .contains(&n.as_str())
        });
        if members.len() != 29 {
            return Err(format!("the request members are {members:?}, not 29"));
        }
        let cells = first_cells(page);
        let rows: std::collections::BTreeSet<&str> = cells
            .iter()
            .map(String::as_str)
            .filter(|c| {
                !c.is_empty() && c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
            })
            .collect();
        for m in &members {
            if !rows.contains(m.as_str()) {
                return Err(format!(
                    "the request member `{m}` has no row in slang-settings.md"
                ));
            }
        }
        for r in &rows {
            if !members.iter().any(|m| m == r) {
                return Err(format!(
                    "the row `{r}` names a request member the worker does not read"
                ));
            }
        }

        // The translate-off formats of `TRANSLATE_OFF_FORMATS` in the bundle builder.
        let table = bundle_rs
            .split("TRANSLATE_OFF_FORMATS: [&str; 6] = [")
            .nth(1)
            .and_then(|s| s.split("];").next())
            .ok_or("no TRANSLATE_OFF_FORMATS table")?;
        let mut formats = Vec::new();
        for line in table.lines().filter(|l| l.contains('"')) {
            let words: Vec<&str> = line.split('"').skip(1).step_by(2).collect();
            if words.len() != 1 || words[0].matches(',').count() != 2 {
                return Err(format!("odd TRANSLATE_OFF_FORMATS row {line}"));
            }
            formats.push(words[0].to_owned());
        }
        if formats.len() != 6 {
            return Err(format!(
                "the bundle has {} translate-off formats, not 6",
                formats.len()
            ));
        }
        for f in &formats {
            if !page.contains(&format!("| `{f}` | `--translate-off-format {f}` |")) {
                return Err(format!("no row for the translate-off format `{f}`"));
            }
        }
        for c in &cells {
            if c.matches(',').count() == 2 && !c.contains('-') && !formats.iter().any(|f| f == c) {
                return Err(format!(
                    "the row `{c}` names a translate-off format the bundle does not have"
                ));
            }
        }

        // The severity options against the table above.
        let mut want: Vec<&str> = WNO_ERROR.to_vec();
        want.sort_unstable();
        let mut have = wno_error_names(page);
        have.sort_unstable();
        if have != want {
            return Err(format!(
                "the -Wno-error options of the page are {have:?}, not {want:?}"
            ));
        }
        Ok(())
    }

    #[test]
    fn slang_settings_page_has_every_worker_option() {
        let request = read("workers/slang/src/request.cpp");
        let main = read("workers/slang/src/main.cpp");
        let bundle_rs = read("crates/craft-slang/src/bundle.rs");
        let emit = read("workers/slang/src/emit.cpp");
        let page = page();

        if let Err(e) = check_rows(&request, &bundle_rs, &page) {
            panic!("{e}");
        }
        if let Err(e) = check_pin(&read("nix/slang.json")) {
            panic!("{e}");
        }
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
    fn slang_settings_rows_fail_when_stale_or_missing() {
        let request = read("workers/slang/src/request.cpp");
        let bundle_rs = read("crates/craft-slang/src/bundle.rs");
        let page = page();
        assert_eq!(check_rows(&request, &bundle_rs, &page), Ok(()));
        // A row for a limit the worker no longer reads.
        let stale = page.replace("| `error_limit` |", "| `error_limit_old` |");
        let e = check_rows(&request, &bundle_rs, &stale).unwrap_err();
        assert!(e.contains("error_limit"), "{e}");
        // A row for a member the worker does not read at all.
        let extra = page.replace("| `top` |", "| `top` |\n| `ghost` |");
        let e = check_rows(&request, &bundle_rs, &extra).unwrap_err();
        assert!(e.contains("ghost"), "{e}");
        // A request that no longer reads `top` leaves a stale row.
        let fewer = request.replace("\"top\"", "\"toq\"");
        assert!(check_rows(&fewer, &bundle_rs, &page).is_err());
        // A format the worker has dropped, and one the page has dropped.
        let dropped = bundle_rs.replace("    \"xilinx,translate_off,translate_on\",\n", "");
        assert_ne!(dropped, bundle_rs);
        let e = check_rows(&request, &dropped, &page).unwrap_err();
        assert!(e.contains("not 6"), "{e}");
        let no_row = page.replace(
            "| `xilinx,translate_off,translate_on` |",
            "| `xilinx,translate_off,translate_onn` |",
        );
        let e = check_rows(&request, &bundle_rs, &no_row).unwrap_err();
        assert!(e.contains("xilinx"), "{e}");
        // A new slang pin, and a stale row with digits or capitals in its name.
        let nix = read("nix/slang.json");
        assert_eq!(check_pin(&nix), Ok(()));
        let bumped = nix.replace(TABLE_COMMIT, "0000000000000000000000000000000000000000");
        assert!(
            check_pin(&bumped)
                .unwrap_err()
                .contains("read WNO_ERROR again")
        );
        let digits = page.replace("| `top` |", "| `top` |\n| `Max2` |");
        let e = check_rows(&request, &bundle_rs, &digits).unwrap_err();
        assert!(e.contains("Max2"), "{e}");
        // A deleted and an altered -Wno-error option.
        let deleted = page.replace("`index-oob`, ", "");
        let e = check_rows(&request, &bundle_rs, &deleted).unwrap_err();
        assert!(e.contains("-Wno-error"), "{e}");
        let altered = page.replace("`range-oob`", "`range-oobb`");
        let e = check_rows(&request, &bundle_rs, &altered).unwrap_err();
        assert!(e.contains("-Wno-error"), "{e}");
    }

    /// The text of `source` without its `//` comments, so that a comment can name a setting.
    fn without_comments(source: &str) -> String {
        source
            .lines()
            .map(|l| l.find("//").map_or(l, |at| &l[..at]))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The sources of the worker other than the request reader, as (file name, text): every
    /// `*.cpp` of `workers/slang/src`, so that a setting moved to a new file is still seen.
    fn worker_sources() -> Vec<(String, String)> {
        let dir = crate::workspace_root().join("workers/slang/src");
        let mut files: Vec<(String, String)> = fs::read_dir(&dir)
            .expect("workers/slang/src")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| crate::frontend::has_ext(n, "cpp") && n != "request.cpp")
            .map(|n| {
                let text = read(&format!("workers/slang/src/{n}"));
                (n, text)
            })
            .collect();
        files.sort();
        files
    }

    /// The fixed settings are bundle members: no source of the worker but the request reader
    /// holds one of their values. The pairs are (file, value).
    fn fixed_settings_in(files: &[(String, String)]) -> Vec<(String, &'static str)> {
        let mut found = Vec::new();
        for (name, text) in files {
            for needle in fixed_values(text) {
                found.push((name.clone(), needle));
            }
        }
        found
    }

    fn fixed_values(main: &str) -> Vec<&'static str> {
        let text = without_comments(main);
        [
            "v1800_20",
            "v1364_",
            "\"SYNTHESIS",
            "SYNTHESIS=",
            "\"synthesis_off\"",
            "\"translate_on\"",
            "\"pragma\"",
            "\"xilinx\"",
        ]
        .into_iter()
        .filter(|needle| text.contains(needle))
        .collect()
    }

    #[test]
    fn main_has_no_fixed_setting() {
        let files = worker_sources();
        assert!(files.iter().any(|(n, _)| n == "main.cpp"));
        assert!(files.iter().any(|(n, _)| n == "astjson.cpp"));
        assert!(files.iter().any(|(n, _)| n == "emit.cpp"));
        assert_eq!(fixed_settings_in(&files), Vec::<(String, &str)>::new());
        // Mutations: a language version, the macro and a format put back each fail, in any file.
        for put_back in [
            "co.languageVersion = LanguageVersion::v1800_2023;",
            "pp.predefines.push_back(\"SYNTHESIS=1\");",
            "lo.commentHandlers[\"pragma\"][\"translate_off\"] = h;",
        ] {
            for at in 0..files.len() {
                let mut mutated = files.clone();
                mutated[at].1 = format!("{}\n{put_back}\n", mutated[at].1);
                assert!(
                    !fixed_settings_in(&mutated).is_empty(),
                    "`{put_back}` was not seen in {}",
                    files[at].0
                );
            }
        }
    }

    /// The includes of the source of the `--ast-json` mode.
    fn includes(source: &str) -> Vec<String> {
        source
            .lines()
            .filter_map(|l| l.trim().strip_prefix("#include"))
            .map(|r| r.trim().to_owned())
            .collect()
    }

    /// Why `astjson.cpp`, `astjson.h` or the branch of `main.cpp` of the `--ast-json` mode
    /// would use the exchange code, or `Ok`.
    fn ast_json_isolated(
        astjson_cpp: &str,
        astjson_h: &str,
        main: &str,
        build: &str,
    ) -> Result<(), String> {
        // The build fails when `astjson.o` has an undefined symbol of the worker (namespace
        // `sc`): this is the check that a macro or a helper cannot get around. `build` is
        // `CMakeLists.txt` and `check-astjson.cmake`.
        for part in [
            "nm",
            "-C --undefined-only",
            " sc::",
            "FATAL_ERROR",
            "add_library(sc_astjson OBJECT src/astjson.cpp)",
            "check-astjson.cmake",
            "-DOBJECTS=$<TARGET_OBJECTS:sc_astjson>",
        ] {
            if !build.contains(part) {
                return Err(format!(
                    "the CMake build does not check astjson.o: no `{part}`"
                ));
            }
        }
        for (name, text) in [("astjson.cpp", astjson_cpp), ("astjson.h", astjson_h)] {
            for line in text.lines() {
                let l = line.trim_start();
                if l != "#pragma once"
                    && ["#define", "#undef", "#pragma", "#if", "#elif"]
                        .iter()
                        .any(|d| l.starts_with(d))
                {
                    return Err(format!("{name} has a preprocessor line `{l}`"));
                }
            }
            for inc in includes(text) {
                let quoted = inc.trim_matches(|c| c == '"' || c == '<' || c == '>');
                let ours = inc.starts_with('"') && !quoted.starts_with("slang/");
                if ours && quoted != "astjson.h" {
                    return Err(format!("{name} includes {inc}, a file of the worker"));
                }
            }
            let text = without_comments(text);
            for word in ["emitExchange", "listKinds", "sc::JsonWriter", "sc::Json"] {
                if text.contains(word) {
                    return Err(format!("{name} uses `{word}` of the exchange code"));
                }
            }
        }
        // In `run`, the `--ast-json` branch returns before the first call of the emitter.
        let code = without_comments(main);
        let branch = code
            .find("if (astJson) {")
            .ok_or("main.cpp has no `if (astJson)` branch")?;
        let emit = code
            .find("emitExchange(")
            .ok_or("main.cpp never calls the emitter")?;
        if branch > emit {
            return Err("main.cpp calls the emitter before the `--ast-json` branch".into());
        }
        let ret = code[branch..]
            .find("return 0;")
            .ok_or("the `--ast-json` branch does not return")?;
        if branch + ret > emit || code[branch..branch + ret].contains("emitExchange") {
            return Err("the `--ast-json` branch does not return before the emitter".into());
        }
        Ok(())
    }

    #[test]
    fn ast_json_mode_does_not_link_emit() {
        let cpp = read("workers/slang/src/astjson.cpp");
        let h = read("workers/slang/src/astjson.h");
        let main = read("workers/slang/src/main.cpp");
        let nix = format!(
            "{}{}",
            read("workers/slang/CMakeLists.txt"),
            read("workers/slang/check-astjson.cmake")
        );
        assert_eq!(ast_json_isolated(&cpp, &h, &main, &nix), Ok(()));
        // Mutations: each way to reach the exchange code from the mode fails.
        let with_emit = cpp.replace(
            "#include \"astjson.h\"",
            "#include \"astjson.h\"\n#include \"emit.h\"",
        );
        assert_ne!(with_emit, cpp);
        let e = ast_json_isolated(&with_emit, &h, &main, &nix).unwrap_err();
        assert!(e.contains("emit.h"), "{e}");
        let with_json = h.replace(
            "#include <vector>",
            "#include <vector>\n#include \"json.h\"",
        );
        assert_ne!(with_json, h);
        let e = ast_json_isolated(&cpp, &with_json, &main, &nix).unwrap_err();
        assert!(e.contains("json.h"), "{e}");
        let with_call = cpp.replace(
            "AddrBuf renumber(slimmed);",
            "sc::emitExchange(compilation);\n    AddrBuf renumber(slimmed);",
        );
        assert_ne!(with_call, cpp);
        let e = ast_json_isolated(&with_call, &h, &main, &nix).unwrap_err();
        assert!(e.contains("emitExchange"), "{e}");
        let late = main.replace("if (astJson) {", "if (astJson && false) {");
        assert_ne!(late, main);
        assert!(ast_json_isolated(&cpp, &h, &late, &nix).is_err());
        let emits = main.replace(
            "if (!sc::writeAstJson(compilation, outFile, astProblem)) {",
            "std::string json = sc::emitExchange(compilation, sm, parsed.files, SC_WORKER_VERSION, 0, false, extra, suppressed);\n        if (json.empty()) {",
        );
        assert_ne!(emits, main);
        assert!(ast_json_isolated(&cpp, &h, &emits, &nix).is_err());
        // A macro that names the header, and a build without the check of the object file.
        let hidden = cpp.replace(
            "#include \"astjson.h\"",
            "#include \"astjson.h\"\n#define H \"emit.h\"\n#include H",
        );
        let e = ast_json_isolated(&hidden, &h, &main, &nix).unwrap_err();
        assert!(e.contains("preprocessor"), "{e}");
        let unchecked = nix.replace("-C --undefined-only", "true");
        assert_ne!(unchecked, nix);
        let e = ast_json_isolated(&cpp, &h, &main, &unchecked).unwrap_err();
        assert!(e.contains("does not check astjson.o"), "{e}");
    }

    #[test]
    fn bundle_carries_every_fixed_setting() {
        let request = read("workers/slang/src/request.cpp");
        let bundle_rs = read("crates/craft-slang/src/bundle.rs");
        let page = page();
        // Every field of `SlangSettings` is read by the worker and has a row on the page.
        let settings = bundle_rs
            .split("pub struct SlangSettings {")
            .nth(1)
            .and_then(|s| s.split("\n}").next())
            .expect("SlangSettings");
        let fields: Vec<String> = settings
            .lines()
            .filter_map(|l| l.trim().strip_prefix("pub "))
            .filter_map(|l| l.split_once(':').map(|(n, _)| n.to_owned()))
            .collect();
        assert_eq!(
            fields,
            [
                "language_version",
                "ignore_unknown_modules",
                "translate_off_formats",
                "synthesis_macro",
                "default_timescale",
                "analysis"
            ]
        );
        let members = request_members(&request);
        for f in &fields {
            assert!(members.contains(f), "the worker does not read `{f}`");
            assert!(page.contains(&format!("| `{f}` |")), "no row for `{f}`");
        }
        // A field that the worker stops reading, and a row that the page loses.
        let fewer = request.replace("\"analysis\"", "\"analyse\"");
        assert!(check_rows(&fewer, &bundle_rs, &page).is_err());
        let no_row = page.replace("| `language_version` |", "| `lang` |");
        assert!(check_rows(&request, &bundle_rs, &no_row).is_err());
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
