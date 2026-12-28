//! The Markdown summary of a sweep against the previous run (`--summary <path>`).
//!
//! The previous run is the newest stamped result file of the same target under
//! `bench/results/` other than the file this sweep wrote, so a sweep that is not recorded is
//! still compared with the last recorded one. Statuses are the strings of the rows.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};

use super::stale::newest_run;
use crate::result_store::Loader;

/// `(design id, status)` of the rows of a sweep.
pub(crate) type Pairs = Vec<(String, String)>;

/// Reads the pairs from the text of a result file.
pub(crate) type Reader = fn(&str) -> Result<Pairs>;

/// The summary text. Counts per status are columns in sorted order. `Newly ok` lists designs
/// that were not `ok` in `prev` and are now; `No longer ok` the reverse. Designs that are not in
/// both runs are in neither list.
pub(crate) fn markdown(
    target_id: &str,
    file: &str,
    prev: Option<&[(String, String)]>,
    new: &[(String, String)],
    notes: &[String],
) -> String {
    let mut counts: BTreeMap<&str, u64> = BTreeMap::new();
    for (_, status) in new {
        *counts.entry(status).or_default() += 1;
    }
    let mut s = format!("### {target_id}\n\nResult file: `{file}`\n\n");
    if counts.is_empty() {
        s.push_str("No variants ran.\n");
    } else {
        let names: Vec<&str> = counts.keys().copied().collect();
        let nums: Vec<String> = counts.values().map(u64::to_string).collect();
        let _ = writeln!(s, "| {} |", names.join(" | "));
        let _ = writeln!(s, "|{}", " --- |".repeat(names.len()));
        let _ = writeln!(s, "| {} |", nums.join(" | "));
    }
    if let Some(prev) = prev {
        let before: BTreeMap<&str, &str> = prev
            .iter()
            .map(|(d, st)| (d.as_str(), st.as_str()))
            .collect();
        let mut newly = Vec::new();
        let mut no_longer = Vec::new();
        for (design, status) in new {
            match before.get(design.as_str()) {
                Some(&"ok") if status != "ok" => no_longer.push(design.as_str()),
                Some(&old) if old != "ok" && status == "ok" => newly.push(design.as_str()),
                _ => {}
            }
        }
        s.push('\n');
        if !newly.is_empty() {
            let _ = writeln!(s, "Newly ok: {}", newly.join(", "));
        }
        if !no_longer.is_empty() {
            let _ = writeln!(s, "No longer ok: {}", no_longer.join(", "));
        }
        if newly.is_empty() && no_longer.is_empty() {
            s.pop();
        }
    }
    for n in notes {
        let _ = write!(s, "\n{n}\n");
    }
    s
}

/// Writes the summary of the sweep whose file is `written` to `out`.
pub(crate) fn write(
    root: &Path,
    out: &Path,
    target_id: &str,
    written: &Path,
    new: &[(String, String)],
    notes: &[String],
    read: Reader,
) -> Result<()> {
    let name = written
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut notes = notes.to_vec();
    let prev = match newest_run(root, target_id, Some(&name))? {
        Some(run) => match Loader::new(root).text(&run) {
            Ok(text) => {
                Some(read(&text).with_context(|| format!("cannot parse {}", run.path.display()))?)
            }
            // A run kept as an entry needs the store; the sweep is written already, so its
            // summary goes without the comparison and says so.
            Err(e) => {
                let note = format!("No comparison with the previous run: {e:#}");
                println!("note: {note}");
                notes.push(note);
                None
            }
        },
        None => None,
    };
    let text = markdown(target_id, &name, prev.as_deref(), new, &notes);
    std::fs::write(out, text).with_context(|| format!("cannot write {}", out.display()))?;
    println!("wrote {}", out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: &[(&str, &str)]) -> Pairs {
        v.iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    }

    #[test]
    fn summary_lists_changes() {
        let prev = p(&[("a", "ok"), ("b", "ok"), ("c", "timeout")]);
        let new = p(&[("a", "ok"), ("b", "error"), ("c", "ok")]);
        assert_eq!(
            markdown("sc-pnr-sky130", "f.json", Some(&prev), &new, &[]),
            "### sc-pnr-sky130\n\nResult file: `f.json`\n\n| error | ok |\n| --- | --- |\n| 1 | 2 |\n\nNewly ok: c\nNo longer ok: b\n"
        );
    }

    #[test]
    fn summary_first_run() {
        let new = p(&[("a", "ok"), ("b", "timeout")]);
        assert_eq!(
            markdown("t", "f.json", None, &new, &[]),
            "### t\n\nResult file: `f.json`\n\n| ok | timeout |\n| --- | --- |\n| 1 | 1 |\n"
        );
    }

    #[test]
    fn no_change_has_no_lists_and_new_designs_are_in_neither() {
        let prev = p(&[("a", "ok")]);
        let new = p(&[("a", "ok"), ("z", "ok")]);
        assert_eq!(
            markdown("t", "f", Some(&prev), &new, &[]),
            "### t\n\nResult file: `f`\n\n| ok |\n| --- |\n| 2 |\n"
        );
    }

    #[test]
    fn write_compares_with_the_newest_other_file() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let d = root
            .join(crate::pulp::set::RESULTS_DIR)
            .join("sc-pnr-sky130");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("20260101T000000Z-sc-pnr-sky130.json"), "old").unwrap();
        std::fs::write(d.join("20270101T000000Z-sc-pnr-sky130.json"), "self").unwrap();
        std::fs::write(d.join(".DS_Store"), "x").unwrap();
        let out = root.join("s.md");
        let read: Reader = |t| {
            assert_eq!(t, "old");
            Ok(p(&[("a", "timeout")]))
        };
        let written = root.join("target/20270101T000000Z-sc-pnr-sky130.json");
        write(
            root,
            &out,
            "sc-pnr-sky130",
            &written,
            &p(&[("a", "ok")]),
            &[],
            read,
        )
        .unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.contains("Newly ok: a\n"), "{text}");
    }
}
