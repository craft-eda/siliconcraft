//! Checks that the page `design/equivalence/slang-settings.md` names every setting that the
//! slang worker applies: every member its request parser reads, every translate-off format and
//! the fixed settings of `main.cpp`.

#[cfg(test)]
mod tests {
    use std::fs;

    fn read(rel: &str) -> String {
        let path = crate::workspace_root().join(rel);
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
    }

    fn page() -> String {
        read("docs/site/src/content/docs/design/equivalence/slang-settings.md")
    }

    /// The names that `source` reads through any of `calls`, e.g. `need(opt, "`: the text up to
    /// the closing quote after each occurrence.
    fn names_after(source: &str, calls: &[&str]) -> Vec<String> {
        let mut out = Vec::new();
        for call in calls {
            let mut rest = source;
            while let Some(at) = rest.find(call) {
                rest = &rest[at + call.len()..];
                let end = rest.find('"').expect("a closing quote");
                out.push(rest[..end].to_string());
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// The members of the request that the parser reads, except the envelope.
    fn request_members(source: &str) -> Vec<String> {
        let mut names = names_after(
            source,
            &[
                "need(opt, \"",
                "opt.get(\"",
                "number(lim, \"",
                "need(lim, \"",
                "need(doc, \"",
                "strings(doc, \"",
                "files(doc, \"",
            ],
        );
        names.retain(|n| !["format", "version", "limits", "options"].contains(&n.as_str()));
        names
    }

    #[test]
    fn slang_settings_page_has_every_worker_option() {
        let request = read("workers/slang/src/request.cpp");
        let main = read("workers/slang/src/main.cpp");
        let page = page();

        let members = request_members(&request);
        // The parser reads 6 members of the bundle, 5 options and 12 limits.
        assert!(
            members.len() >= 23,
            "the request parser scan found only {members:?}"
        );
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

        // The fixed settings of `main.cpp`, each with its driver flag.
        let fixed = [
            ("LanguageVersion::v1800_2023", "--std 1800-2023"),
            (
                "CompilationFlags::IgnoreUnknownModules",
                "--ignore-unknown-modules",
            ),
            ("predefines.push_back(\"SYNTHESIS=1\")", "-D SYNTHESIS=1"),
            ("--timescale", "--timescale"),
            ("--allow-use-before-declare", "--allow-use-before-declare"),
            ("CompatMode::Vcs", "--compat vcs"),
        ];
        for (code, flag) in fixed {
            assert!(main.contains(code), "main.cpp no longer holds `{code}`");
            assert!(page.contains(flag), "no row for `{flag}`");
        }
        // The default flag of CompilationOptions that the driver clears, and analysis.
        assert!(page.contains("--allow-toplevel-iface-ports"));
        assert!(page.contains("--disable-analysis"));
        assert!(
            !main.contains("co.flags = "),
            "main.cpp replaces the default flags"
        );
        assert!(
            !main.contains("analysis::"),
            "main.cpp runs an analysis; the page says it is off"
        );
        // Every compilation flag the worker sets by name has a row.
        for f in main.split("co.flags |= ast::CompilationFlags::").skip(1) {
            let name: String = f.chars().take_while(|c| c.is_alphanumeric()).collect();
            assert!(page.contains(&name), "no row for the flag `{name}`");
        }
    }
}
