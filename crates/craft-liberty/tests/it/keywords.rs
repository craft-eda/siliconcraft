//! The Liberty inventory and the construct table match both ways: every inventory entry has a
//! row in the same context, and every row has an inventory entry. A row kept on purpose
//! without a source is an entry with version `extra`. The citations name a printed page of a
//! listed document.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_format::coverage::{EXTRA, parse_inventory, report};

#[test]
fn the_inventory_and_the_table_match() {
    let items = parse_inventory(craft_liberty::INVENTORY).unwrap();
    assert!(
        items.len() >= 1500,
        "inventory is too short: {}",
        items.len()
    );
    let r = report(craft_liberty::CONSTRUCTS, &items);
    assert_eq!(r.problems(), Vec::<String>::new());
}

#[test]
fn extra_rows_carry_a_reason() {
    for item in parse_inventory(craft_liberty::INVENTORY).unwrap() {
        if item.version != EXTRA {
            assert!(craft_liberty::VERSIONS.contains(&item.version), "{item:?}");
            continue;
        }
        let reason = item.reference.trim();
        assert!(
            reason.split_whitespace().count() >= 3
                && !reason.contains(item.name)
                && !reason.eq_ignore_ascii_case(item.context),
            "extra row needs a reason: {item:?}"
        );
    }
}

/// The keys of the Liberty inventory before the move to suite R-2020.09: a library written
/// against that suite reads as before while the new inventory has all of them.
const LIBERTY_PREVIOUS_KEYS: &str = include_str!("../data/liberty-previous-keys.tsv");

#[test]
fn the_inventory_keeps_every_key_of_the_previous_one() {
    let now: std::collections::HashSet<(&str, &str)> = parse_inventory(craft_liberty::INVENTORY)
        .unwrap()
        .iter()
        .map(|i| (i.context, i.name))
        .collect();
    let mut checked = 0;
    for line in LIBERTY_PREVIOUS_KEYS
        .lines()
        .filter(|l| !l.starts_with('#'))
    {
        let (context, name) = line.split_once('\t').unwrap();
        assert!(now.contains(&(context, name)), "dropped: {context} {name}");
        checked += 1;
    }
    assert_eq!(checked, 995);
}

/// True if `s` is `prefix`, a page number `p<digits>` and `, ` followed by a title.
fn cites_page(s: &str, prefix: &str) -> bool {
    let Some(rest) = s.strip_prefix(prefix) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix('p') else {
        return false;
    };
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && rest[digits..].starts_with(", ") && rest.len() > digits + 2
}

/// The documents a Liberty inventory entry cites: the citation prefix, the version column that
/// goes with it and the least number of entries that cite it.
const LIBERTY_SOURCES: &[(&str, &str, usize)] = &[
    ("RM ", "2020.09", 898),
    ("UG1 ", "2020.09", 600),
    ("UG2 ", "UG2-2007.03", 2),
    ("CCST ", "CCST-3.4", 4),
    ("CCSN ", "CCSN-1.4", 5),
    ("CCSP ", "CCSP-5.0", 4),
];

#[test]
fn liberty_entries_cite_a_printed_page_of_a_listed_document() {
    let mut cited = 0;
    let mut per_source = vec![0_usize; LIBERTY_SOURCES.len()];
    for item in parse_inventory(craft_liberty::INVENTORY).unwrap() {
        if item.version == EXTRA {
            continue;
        }
        for part in item.reference.split("; ") {
            let (i, (_, version, _)) = LIBERTY_SOURCES
                .iter()
                .enumerate()
                .find(|(_, (prefix, _, _))| cites_page(part, prefix))
                .unwrap_or_else(|| panic!("no page of a listed document in {item:?}"));
            // The version column names the document, so one entry cannot cite two versions.
            assert_eq!(item.version, *version, "{item:?}");
            per_source[i] += 1;
        }
        cited += 1;
    }
    assert!(cited >= 1500, "{cited}");
    for ((prefix, _, least), n) in LIBERTY_SOURCES.iter().zip(per_source) {
        assert!(n >= *least, "{prefix}: {n} entries, want {least}");
    }
}

#[test]
fn physical_library_has_only_its_top_rows() {
    // User Guide Volume 2 describes a physical library: a file with a `phys_library` group
    // instead of a `library` group. It is not Liberty cell input and is not inventoried; the
    // two names that start such a file are errors in the context `top`.
    let items = parse_inventory(craft_liberty::INVENTORY).unwrap();
    let ug2: Vec<_> = items
        .iter()
        .filter(|i| i.reference.starts_with("UG2 "))
        .map(|i| (i.context, i.name))
        .collect();
    assert_eq!(ug2, [("top", "phys_library"), ("top", "physical_library")]);
    for (context, name) in ug2 {
        let row = craft_liberty::CONSTRUCTS
            .iter()
            .find(|c| c.context == context && c.name == name)
            .unwrap();
        assert_eq!(row.support, craft_format::coverage::Support::Error);
    }
}

/// The local copies of the documents that rows of the new sources cite, by citation prefix: the
/// file name and how a page footer reads. The copies are not part of the repository; the test
/// below finds them in `SC_LIBERTY_REFS` or in `.scratch/refs/liberty` of a parent directory.
const LIBERTY_TEXTS: &[(&str, &str, Footer)] = &[
    (
        "UG1 ",
        "lug1.txt",
        Footer::Starts("Liberty User Guide Volume 1"),
    ),
    (
        "UG2 ",
        "lug2.txt",
        Footer::Starts("Liberty User Guide Volume 2"),
    ),
    (
        "CCST ",
        "ccs_timing_char_guide_v3.4.txt",
        Footer::Starts("Version 3.4"),
    ),
    (
        "CCSN ",
        "ccsn_characterization_guideline_v1.4.txt",
        Footer::Number,
    ),
    ("CCSP ", "ccs_power_char_guideline_5.0.txt", Footer::Number),
];

/// How the last line of a printed page reads.
#[derive(Clone, Copy)]
enum Footer {
    /// A line that starts with this text and ends with the page number.
    Starts(&'static str),
    /// A line of spaces, the page number and nothing else.
    Number,
}

impl Footer {
    /// The page number if `line` is a page footer.
    fn page(self, line: &str) -> Option<u32> {
        match self {
            Footer::Starts(head) => line
                .trim_start()
                .strip_prefix(head)?
                .split_whitespace()
                .last()?
                .parse()
                .ok(),
            Footer::Number => {
                if line.len() - line.trim_start().len() >= 20 {
                    line.trim().parse().ok()
                } else {
                    None
                }
            }
        }
    }
}

/// The text of every printed page: a page ends at its footer.
fn pages_of(text: &str, footer: Footer) -> std::collections::BTreeMap<u32, String> {
    let mut pages = std::collections::BTreeMap::new();
    let mut cur = String::new();
    for line in text.lines() {
        cur.push_str(line);
        cur.push('\n');
        if let Some(n) = footer.page(line) {
            pages.entry(n).or_insert_with(|| std::mem::take(&mut cur));
            cur.clear();
        }
    }
    pages
}

fn squeeze(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// True if `name` is in `text` as a whole word. A name that ends in `*` is a prefix: it needs
/// no boundary after it.
fn has_name(text: &str, name: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let (stem, prefix) = match name.strip_suffix('*') {
        Some(stem) => (stem, true),
        None => (name, false),
    };
    text.match_indices(stem).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + stem.len()..].chars().next();
        !before.is_some_and(word) && (prefix || !after.is_some_and(word))
    })
}

fn liberty_refs_dir() -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("SC_LIBERTY_REFS") {
        return Some(p.into());
    }
    let here = std::path::Path::new(crate::manifest_dir());
    here.ancestors()
        .map(|a| a.join(".scratch/refs/liberty"))
        .find(|d| d.join("lrm.txt").is_file())
}

#[test]
fn liberty_citations_match_the_reference_texts() {
    let Some(dir) = liberty_refs_dir() else {
        eprintln!("no local copy of the Liberty references; set SC_LIBERTY_REFS to check them");
        return;
    };
    let mut docs = Vec::new();
    for (prefix, file, footer) in LIBERTY_TEXTS {
        let Ok(text) = std::fs::read_to_string(dir.join(file)) else {
            eprintln!(
                "{file} is missing in {}; skipping the citation check",
                dir.display()
            );
            return;
        };
        docs.push((*prefix, pages_of(&text, *footer)));
    }
    let mut checked = 0;
    for item in parse_inventory(craft_liberty::INVENTORY).unwrap() {
        for part in item.reference.split("; ") {
            let Some((prefix, pages)) = docs.iter().find(|d| part.starts_with(d.0)) else {
                continue;
            };
            let rest = &part[prefix.len() + 1..];
            let (page, heading) = rest.split_once(", ").unwrap();
            let page: u32 = page.parse().unwrap();
            let text = pages
                .get(&page)
                .unwrap_or_else(|| panic!("no page {page} in {item:?}"));
            // The heading and every cited name are on the cited page.
            assert!(
                squeeze(text).contains(&squeeze(heading)),
                "the heading is not on the page: {item:?}"
            );
            assert!(
                has_name(text, item.name),
                "the name is not on the page: {item:?}"
            );
            checked += 1;
        }
    }
    assert!(checked >= 600, "{checked}");
}
