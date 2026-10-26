//! The check that the diagnostic code registry is complete.
//!
//! The registry itself is `sc_app::codes::registered()`.

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use sc_app::codes::registered;

    /// The code strings of every `const NAME: Code = Code::new("...")` in the sources under
    /// `dir` that is `pub` or `pub(crate)`, with the file that defines it.
    fn constants(dir: &Path, out: &mut Vec<(String, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let path = e.path();
            if path.is_dir() {
                constants(&path, out);
            } else if path.extension().is_some_and(|x| x == "rs") {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                for line in text.lines() {
                    let line = line.trim_start();
                    let Some(rest) = line
                        .strip_prefix("pub const ")
                        .or_else(|| line.strip_prefix("pub(crate) const "))
                    else {
                        continue;
                    };
                    if !rest.contains(": Code = Code::new(\"") {
                        continue;
                    }
                    let Some(start) = rest.find("Code::new(\"") else {
                        continue;
                    };
                    let tail = &rest[start + "Code::new(\"".len()..];
                    if let Some(end) = tail.find('"') {
                        out.push((tail[..end].to_owned(), path.display().to_string()));
                    }
                }
            }
        }
    }

    #[test]
    fn every_code_constant_is_registered_exactly_once() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates");
        let mut consts = Vec::new();
        for krate in registered() {
            constants(&root.join(krate.krate).join("src"), &mut consts);
        }
        assert!(consts.len() > 60, "found only {} constants", consts.len());

        // No two constants share a string.
        let mut by_string: BTreeMap<&str, &str> = BTreeMap::new();
        for (s, file) in &consts {
            if let Some(prev) = by_string.insert(s, file) {
                panic!("code {s} is defined in {prev} and in {file}");
            }
        }

        // The registry lists each code once, and no two entries share a string.
        let mut registry: BTreeMap<&str, usize> = BTreeMap::new();
        for krate in registered() {
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                assert!(c.code.is_valid(), "{}", c.code.as_str());
                assert!(
                    !c.summary.is_empty() && !c.explanation.is_empty(),
                    "{} needs a summary and an explanation",
                    c.code.as_str()
                );
                *registry.entry(c.code.as_str()).or_default() += 1;
            }
        }
        for (s, n) in &registry {
            assert_eq!(*n, 1, "code {s} is registered {n} times");
        }

        // Every constant is registered, and every registered code has a constant. The API
        // codes are registered inline, so they have no constant.
        for s in by_string.keys() {
            assert!(registry.contains_key(s), "code {s} is not registered");
        }
        for s in registry.keys() {
            assert!(
                by_string.contains_key(s) || s.starts_with("API"),
                "registered code {s} has no constant"
            );
        }
    }

    #[test]
    fn each_crate_uses_its_own_prefixes() {
        let prefixes = [
            ("sc-api", vec!["API"]),
            ("sc-kernel", vec!["KRN"]),
            (
                "sc-io",
                vec!["BKS", "DEF", "IO", "LEF", "LIB", "SDC", "VLG"],
            ),
            ("sc-db", vec!["SCL", "DB"]),
            ("sc-libbuild", vec!["LB"]),
            ("sc-word", vec!["WRD"]),
            ("sc-bit", vec!["BIT"]),
            ("sc-worker", vec!["WRK"]),
            ("sc-frontend", vec!["RTL"]),
            ("sc-app", vec!["APP"]),
        ];
        for krate in registered() {
            let want = &prefixes
                .iter()
                .find(|(n, _)| *n == krate.krate)
                .expect("crate listed")
                .1;
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                let letters: String = c
                    .code
                    .as_str()
                    .chars()
                    .take_while(char::is_ascii_uppercase)
                    .collect();
                assert!(want.contains(&letters.as_str()), "{}", c.code.as_str());
            }
        }
    }

    #[test]
    fn explanations_end_with_severity() {
        for krate in registered() {
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                let s = c.code.as_str();
                // The older tables (API, KRN, IO and the format readers, 78 codes) have no
                // severity line yet (#156); only the prefixes below are checked.
                if !["APP", "DB", "WRD", "BIT", "WRK", "RTL"]
                    .iter()
                    .any(|p| s.starts_with(p))
                {
                    continue;
                }
                let text = c
                    .explanation
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                let last = text
                    .rsplit_once(". ")
                    .map_or(text.as_str(), |(_, last)| last);
                let sev = last
                    .strip_prefix("Severity: ")
                    .and_then(|r| r.strip_suffix('.'));
                assert!(
                    matches!(sev, Some("error" | "warning" | "note")),
                    "{s}: {last}"
                );
            }
        }
    }
}
