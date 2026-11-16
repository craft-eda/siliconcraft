//! Prose checks of the docs with Vale (`cargo xtask docs build`). The config is `.vale.ini` at the
//! root and the rules are `docs/vale/SC/*.yml` (every page) and `docs/vale/SCGuide/*.yml` (guide pages); the design is on the page "Writing design pages".
//! Vale reads the generated pages too, so a hit in one is fixed in its source. An alert of level
//! `error` fails the step; a warning is printed.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// The part of a Vale alert that the step uses.
#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    #[serde(rename = "Check")]
    pub check: String,
    #[serde(rename = "Line")]
    pub line: u32,
    #[serde(rename = "Message")]
    pub message: String,
    #[serde(rename = "Severity")]
    pub severity: String,
    #[serde(rename = "Match")]
    pub matched: String,
    #[serde(rename = "Span")]
    pub span: (u32, u32),
}

/// The folder of the pages that are checked, relative to the root.
const PAGES: &str = "docs/site/src/content/docs";

/// Runs Vale over the pages below `root` and returns the alerts by file (relative path).
pub fn lint(root: &Path) -> Result<BTreeMap<String, Vec<Alert>>> {
    let out = Command::new("vale")
        .current_dir(root)
        .args(["--config", ".vale.ini", "--output=JSON", "--no-wrap", PAGES])
        .output()
        .context("cannot start `vale` (it comes from `nix develop`)")?;
    let text = String::from_utf8(out.stdout).context("vale output is not UTF-8")?;
    if text.trim().is_empty() {
        // No alert prints nothing on some versions; a failure with no output is an error.
        if out.status.success() {
            return Ok(BTreeMap::new());
        }
        bail!(
            "vale failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    serde_json::from_str(&text).with_context(|| {
        format!(
            "cannot read the output of vale: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )
    })
}

/// One line per alert, `file:line:column: level Rule: message`. A rule that matches from the
/// start of the line (`SC.Future`) shows the end of its match, which holds the word.
pub fn render(alerts: &BTreeMap<String, Vec<Alert>>) -> Vec<String> {
    let mut lines = Vec::new();
    for (file, list) in alerts {
        for a in list {
            let tail: String = {
                let n = a.matched.chars().count();
                a.matched.chars().skip(n.saturating_sub(40)).collect()
            };
            lines.push(format!(
                "{file}:{}:{}: {} {}: {} (at `{}`)",
                a.line,
                a.span.0,
                a.severity,
                a.check,
                a.message,
                tail.trim()
            ));
        }
    }
    lines
}

/// Checks the pages below `root`: prints every alert and fails when one is an error.
pub fn check(root: &Path) -> Result<()> {
    eprintln!("$ vale {PAGES}");
    let alerts = lint(root)?;
    for l in render(&alerts) {
        eprintln!("{l}");
    }
    let all = alerts.values().flatten();
    let errors = all.clone().filter(|a| a.severity == "error").count();
    let warnings = all.count() - errors;
    eprintln!("vale: {errors} error(s), {warnings} warning(s)");
    if errors > 0 {
        bail!("vale: {errors} prose error(s) in the docs");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Copies the real config and rules into a temporary root, writes the pages `files` (paths
    /// below the pages folder) and runs the step's own `lint` on it.
    fn run(files: &[(&str, &str)]) -> BTreeMap<String, Vec<Alert>> {
        let real = xtask::workspace_root();
        let tmp = tempfile::tempdir().unwrap();
        fs::copy(real.join(".vale.ini"), tmp.path().join(".vale.ini")).unwrap();
        for style in ["SC", "SCGuide"] {
            let to = tmp.path().join("docs/vale").join(style);
            fs::create_dir_all(&to).unwrap();
            for e in fs::read_dir(real.join("docs/vale").join(style)).unwrap() {
                let e = e.unwrap();
                fs::copy(e.path(), to.join(e.file_name())).unwrap();
            }
        }
        for (name, body) in files {
            let p = tmp.path().join(PAGES).join(name);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        lint(tmp.path()).unwrap()
    }

    /// `(check, line)` of every alert of one page, in order.
    fn hits(alerts: &BTreeMap<String, Vec<Alert>>, page: &str) -> Vec<(String, u32)> {
        alerts
            .get(&format!("{PAGES}/{page}"))
            .map(|l| l.iter().map(|a| (a.check.clone(), a.line)).collect())
            .unwrap_or_default()
    }

    fn at(rule: &str, line: u32) -> (String, u32) {
        (rule.to_owned(), line)
    }

    #[test]
    fn an_em_dash_is_an_error_on_its_line() {
        let a = run(&[("design/a.md", "# T\n\nOne \u{2014} two.\n")]);
        assert_eq!(hits(&a, "design/a.md"), [at("SC.EmDash", 3)]);
        assert_eq!(a[&format!("{PAGES}/design/a.md")][0].severity, "error");
    }

    #[test]
    fn a_vendor_product_name_is_an_error() {
        let a = run(&[("design/a.md", "# T\n\nWe compare with Calibre here.\n")]);
        assert_eq!(hits(&a, "design/a.md"), [at("SC.Vendor", 3)]);
        assert_eq!(a[&format!("{PAGES}/design/a.md")][0].severity, "error");
    }

    #[test]
    fn future_wording_is_an_error_but_a_quotation_is_not() {
        let body = "# T\n\n\
            The router will use it.\n\n\
            The pass is not yet done, for now.\n\n\
            A report says \"an incomplete list will typically cause a mismatch\" [@x].\n\n\
            > A quoted source will say what it wants.\n\n\
            The pass runs soon after: \"first\" and then it will end.\n";
        let a = run(&[("design/a.md", body)]);
        assert_eq!(
            hits(&a, "design/a.md"),
            [at("SC.Future", 3), at("SC.Future", 5), at("SC.Future", 11)]
        );
        for x in &a[&format!("{PAGES}/design/a.md")] {
            assert_eq!(x.severity, "error");
        }
    }

    #[test]
    fn diagnostic_codes_are_an_error_on_guide_pages_only() {
        let body = "# T\n\nThe warning FLP0045 is raised.\n\n```text\nFLP0046 in a block\n```\n";
        let a = run(&[("guide/g.md", body), ("design/d.md", body)]);
        assert_eq!(hits(&a, "guide/g.md"), [at("SCGuide.GuideCodes", 3)]);
        assert_eq!(hits(&a, "design/d.md"), []);
    }

    #[test]
    fn a_sentence_over_35_words_is_a_warning_on_guide_pages_only() {
        let long = vec!["word"; 36].join(" ");
        let fine = vec!["word"; 35].join(" ");
        let a = run(&[
            ("guide/g.md", &format!("# T\n\n{long}.\n\n{fine}.\n")),
            ("design/d.md", &format!("# T\n\n{long}.\n")),
        ]);
        assert_eq!(hits(&a, "guide/g.md"), [at("SCGuide.SentenceLength", 3)]);
        assert_eq!(a[&format!("{PAGES}/guide/g.md")][0].severity, "warning");
        assert_eq!(hits(&a, "design/d.md"), []);
    }

    #[test]
    fn a_filler_word_is_a_warning_and_the_listed_phrases_are_not_hits() {
        let body = "# T\n\nThis is simply wrong.\n\nA just-in-time runner.\n\nIt is just wrong.\n";
        let a = run(&[("design/a.md", body)]);
        assert_eq!(
            hits(&a, "design/a.md"),
            [at("SC.Filler", 3), at("SC.Filler", 7)]
        );
        assert_eq!(a[&format!("{PAGES}/design/a.md")][0].severity, "warning");
    }

    #[test]
    fn render_names_file_line_rule_and_the_word() {
        let a = run(&[("design/a.md", "# T\n\nThe router will use it.\n")]);
        let lines = render(&a);
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].starts_with(&format!("{PAGES}/design/a.md:3:1: error SC.Future: ")),
            "{}",
            lines[0]
        );
        assert!(lines[0].ends_with("(at `The router will`)"), "{}", lines[0]);
    }
}
