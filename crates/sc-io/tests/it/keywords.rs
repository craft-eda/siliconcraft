//! The inventories of the published references and the construct tables match both ways:
//! every inventory entry has a row in the same context, and every row has an inventory entry.
//! A row kept on purpose without a source is an entry with version `extra`.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_format::coverage::{Construct, EXTRA, parse_inventory, report};

/// A format with a reader: its name, construct table, inventory, the least number of inventory
/// entries and the versions that entries may cite. A new reader adds one entry here.
struct Format {
    name: &'static str,
    table: &'static [Construct],
    inventory: &'static str,
    min_entries: usize,
    versions: &'static [&'static str],
}

const FORMATS: &[Format] = &[
    Format {
        name: "LEF",
        table: sc_io::lef::CONSTRUCTS,
        inventory: sc_io::lef::INVENTORY,
        min_entries: 300,
        versions: sc_io::lef::VERSIONS,
    },
    Format {
        name: "Bookshelf",
        table: sc_io::bookshelf::CONSTRUCTS,
        inventory: sc_io::bookshelf::INVENTORY,
        min_entries: 60,
        versions: sc_io::bookshelf::VERSIONS,
    },
    Format {
        name: "Verilog",
        table: sc_io::verilog::CONSTRUCTS,
        inventory: sc_io::verilog::INVENTORY,
        min_entries: 300,
        versions: sc_io::verilog::VERSIONS,
    },
    Format {
        name: "DEF",
        table: sc_io::def::CONSTRUCTS,
        inventory: sc_io::def::INVENTORY,
        min_entries: 350,
        versions: sc_io::def::VERSIONS,
    },
    Format {
        name: "Route guides",
        table: sc_io::guides::CONSTRUCTS,
        inventory: sc_io::guides::INVENTORY,
        min_entries: 5,
        versions: sc_io::guides::VERSIONS,
    },
    Format {
        name: "Layer map (technology file)",
        table: sc_io::gds::CONSTRUCTS,
        inventory: sc_io::gds::INVENTORY,
        min_entries: 70,
        versions: sc_io::gds::VERSIONS,
    },
    Format {
        name: "ISPD 2008 global routing",
        table: sc_io::ispd08::CONSTRUCTS,
        inventory: sc_io::ispd08::INVENTORY,
        min_entries: 15,
        versions: sc_io::ispd08::VERSIONS,
    },
    Format {
        name: "SDC",
        table: sc_io::sdc::CONSTRUCTS,
        inventory: sc_io::sdc::INVENTORY,
        min_entries: 450,
        versions: sc_io::sdc::VERSIONS,
    },
];

#[test]
fn inventories_and_tables_match() {
    for f in FORMATS {
        let items = parse_inventory(f.inventory).unwrap();
        assert!(
            items.len() >= f.min_entries,
            "{} inventory is too short: {}",
            f.name,
            items.len()
        );
        let r = report(f.table, &items);
        assert_eq!(r.problems(), Vec::<String>::new(), "{}", f.name);
    }
}

#[test]
fn an_entry_without_a_row_is_reported() {
    let items =
        parse_inventory("VERSION\ttop\t5.7\tp1\t\nNOT_A_KEYWORD\ttop\t5.7\tp2\t\n").unwrap();
    let r = report(sc_io::lef::CONSTRUCTS, &items);
    assert_eq!(r.unclassified, ["top: NOT_A_KEYWORD"]);
}

#[test]
fn a_keyword_in_the_wrong_context_is_reported() {
    // `RECT` is a PORT clause, not a top level statement.
    let items = parse_inventory("RECT\ttop\t5.7\tp1\t\n").unwrap();
    let r = report(sc_io::lef::CONSTRUCTS, &items);
    assert_eq!(r.unclassified, ["top: RECT"]);
}

#[test]
fn a_row_without_an_entry_is_reported() {
    let items = parse_inventory("VERSION\ttop\t5.7\tp1\t\n").unwrap();
    let r = report(sc_io::lef::CONSTRUCTS, &items);
    assert!(r.stray.contains(&"top: BUSBITCHARS".to_owned()));
}

#[test]
fn extra_rows_carry_a_reason() {
    for f in FORMATS {
        for item in parse_inventory(f.inventory).unwrap() {
            if item.version != EXTRA {
                assert!(f.versions.contains(&item.version), "{item:?}");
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
}

#[test]
fn bookshelf_versions_follow_the_source() {
    // Only the route information fields are cited to DAC 2012; Limbo is the source of the rest.
    const ROUTE_INFO: [&str; 9] = [
        "Grid",
        "VerticalCapacity",
        "HorizontalCapacity",
        "MinWireWidth",
        "MinWireSpacing",
        "ViaSpacing",
        "GridOrigin",
        "TileSize",
        "BlockagePorosity",
    ];
    for item in parse_inventory(sc_io::bookshelf::INVENTORY).unwrap() {
        let want = if item.version == EXTRA {
            EXTRA
        } else if item.context == "route" && ROUTE_INFO.contains(&item.name) {
            "DAC2012"
        } else {
            "Limbo"
        };
        assert_eq!(item.version, want, "{item:?}");
    }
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

#[test]
fn has_name_needs_a_boundary_on_both_sides() {
    assert!(has_name("mode (a, b);", "mode"));
    assert!(has_name("a mode attribute", "mode"));
    assert!(!has_name("conditional modeling", "mode"));
    assert!(!has_name("the submode group", "mode"));
    assert!(has_name("variable_i_range", "variable_*"));
    assert!(!has_name("invariable_range", "variable_*"));
}

#[test]
fn verilog_entries_cite_a_clause_and_a_page() {
    let items = parse_inventory(sc_io::verilog::INVENTORY).unwrap();
    for item in &items {
        for part in item.reference.split("; ") {
            let rest = part
                .strip_prefix("cl. ")
                .unwrap_or_else(|| panic!("no clause in {item:?}"));
            let (num, rest) = rest.split_once(' ').unwrap();
            let first = num.chars().next().unwrap();
            assert!(
                (first.is_ascii_digit() || first == 'A')
                    && num.split('.').all(|p| !p.is_empty())
                    && cites_page(rest, ""),
                "bad clause or page in {item:?}"
            );
        }
        assert_eq!(item.version, "1800-2023", "{item:?}");
    }
    // Annex B, Table B.1 lists 248 reserved keywords; clause 22 has 22 compiler directives
    // in the table (`celldefine and `endcelldefine share a clause).
    let count = |ctx: &str| items.iter().filter(|i| i.context == ctx).count();
    assert_eq!(count("keyword"), 248);
    assert_eq!(count("directive"), 22);
    for item in items.iter().filter(|i| i.context == "directive") {
        assert!(item.reference.starts_with("cl. 22."), "{item:?}");
    }
}

/// The LEF and DEF inventories with the version ranges of their construct tables.
fn lefdef() -> [(
    &'static str,
    &'static str,
    &'static [sc_io::lefdef::Introduced],
); 2] {
    [
        (
            "LEF",
            sc_io::lef::INVENTORY,
            sc_io::lef::constructs::INTRODUCED,
        ),
        (
            "DEF",
            sc_io::def::INVENTORY,
            sc_io::def::constructs::INTRODUCED,
        ),
    ]
}

/// A part of a LEF or DEF citation: the document it cites.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LefDefDoc {
    /// The LEF/DEF Language Reference 6.0.
    Ref60,
    /// The LEF/DEF Language Reference 5.8.
    Ref58,
    /// What's New in LEF/DEF 6.0.
    New60,
    /// What's New in LEF/DEF 5.8.
    New58,
    /// The Si2 5.8 parser grammar (`lef.y` or `def.y`).
    Grammar,
}

/// The citation prefixes of the LEF and DEF documents. A What's New prefix comes before the
/// Language Reference of the same version, which is a prefix of it.
const LEFDEF_DOCS: &[(&str, LefDefDoc)] = &[
    ("LEF/DEF 6.0 What's New ", LefDefDoc::New60),
    ("LEF/DEF 5.8 What's New ", LefDefDoc::New58),
    ("LEF/DEF 6.0 ", LefDefDoc::Ref60),
    ("LEF/DEF 5.8 ", LefDefDoc::Ref58),
    ("Si2 lef.y 5.8, rule ", LefDefDoc::Grammar),
    ("Si2 def.y 5.8, rule ", LefDefDoc::Grammar),
];

/// The document a part of a citation cites, and the rest of the part.
fn lefdef_doc(part: &str) -> Option<(LefDefDoc, &str)> {
    LEFDEF_DOCS
        .iter()
        .find_map(|(prefix, doc)| part.strip_prefix(prefix).map(|rest| (*doc, rest)))
}

#[test]
fn lefdef_entries_cite_the_references() {
    for (format, inventory, _) in lefdef() {
        let mut per_doc = [0_usize; 5];
        for item in parse_inventory(inventory).unwrap() {
            if item.version == EXTRA {
                continue;
            }
            let mut docs = Vec::new();
            for part in item.reference.split("; ") {
                let (doc, rest) = lefdef_doc(part)
                    .unwrap_or_else(|| panic!("{format}: no listed document in {item:?}"));
                if doc != LefDefDoc::Grammar {
                    assert!(cites_page(rest, ""), "{format}: no page in {item:?}");
                }
                docs.push(doc);
                per_doc[doc as usize] += 1;
            }
            // The version column names the Language Reference that has the construct: 6.0
            // when the 6.0 reference has it, else 5.8.
            let in60 = docs.contains(&LefDefDoc::Ref60);
            assert_eq!(
                item.version,
                if in60 { "6.0" } else { "5.8" },
                "{format}: {item:?}"
            );
            // The What's New documents are the source of the differences between versions.
            if item.note.contains("new in 5.8") {
                assert!(docs.contains(&LefDefDoc::New58), "{format}: {item:?}");
            }
            if item.note.contains("new in 6.0") || item.note.contains("removed in 6.0") {
                assert!(docs.contains(&LefDefDoc::New60), "{format}: {item:?}");
            }
            if item.note.contains("removed in 6.0") {
                assert!(
                    !in60,
                    "{format}: a removed construct in the 6.0 reference: {item:?}"
                );
            }
            assert_eq!(
                item.note.contains("parser only"),
                docs.contains(&LefDefDoc::Grammar),
                "{format}: {item:?}"
            );
            assert!(
                docs.iter()
                    .any(|d| matches!(d, LefDefDoc::Ref60 | LefDefDoc::Ref58 | LefDefDoc::Grammar))
                    || item.note.contains("removed in 6.0"),
                "{format}: no reference text in {item:?}"
            );
        }
        // The 6.0 reference is the primary one.
        let [ref60, ref58, ..] = per_doc;
        assert!(ref60 > 3 * ref58, "{format}: {per_doc:?}");
    }
}

#[test]
fn version_ranges_match_the_inventory_notes() {
    use sc_io::lefdef::Version::{V5_7, V5_8, V6_0};
    for (format, inventory, introduced) in lefdef() {
        let items = parse_inventory(inventory).unwrap();
        for item in &items {
            let want = if item.note.contains("new in 5.8") {
                Some((V5_8, None))
            } else if item.note.contains("new in 6.0") {
                Some((V6_0, None))
            } else if item.note.contains("removed in 6.0") {
                Some((V5_7, Some(V6_0)))
            } else {
                None
            };
            let got = sc_io::lefdef::range(introduced, item.context, item.name);
            assert_eq!(got, want, "{format}: {item:?}");
        }
        for (context, name, _, _) in introduced {
            assert!(
                items
                    .iter()
                    .any(|i| i.context == *context && i.name == *name),
                "{format}: {context} {name} has a version range but no inventory entry"
            );
        }
    }
}

/// The local copies of the LEF and DEF documents: the citation document, the file name and the
/// date that starts a page footer.
const LEFDEF_TEXTS: &[(LefDefDoc, &str, &str)] = &[
    (LefDefDoc::Ref60, "lefdef6man.txt", "April 2023"),
    (LefDefDoc::Ref58, "lefdefref.txt", "March 2020"),
    (LefDefDoc::New60, "lefdef6WN.txt", "January 2023"),
    (LefDefDoc::New58, "lefdefWN.txt", "March 2020"),
];

/// The text of every printed page of a LEF/DEF document: a page ends at its footer, a line
/// that starts with `date`, then the page number, then `Product Version`.
fn lefdef_pages(text: &str, date: &str) -> std::collections::BTreeMap<u32, String> {
    let mut pages = std::collections::BTreeMap::new();
    let mut cur = String::new();
    for line in text.lines() {
        cur.push_str(line);
        cur.push('\n');
        let page = line
            .trim_start()
            .strip_prefix(date)
            .filter(|rest| rest.contains("Product Version"))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|n| n.parse::<u32>().ok());
        if let Some(n) = page {
            pages.entry(n).or_insert_with(|| std::mem::take(&mut cur));
            cur.clear();
        }
    }
    pages
}

fn lefdef_refs_dir() -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("SC_LEFDEF_REFS") {
        return Some(p.into());
    }
    let here = std::path::Path::new(crate::manifest_dir());
    here.ancestors()
        .map(|a| a.join(".scratch/refs/lefdef"))
        .find(|d| d.join("lefdef6man.txt").is_file())
}

/// The longest distance, in pages, from a section heading of a Language Reference to a page
/// that an entry cites under it (the routing layer chapter).
const MAX_SECTION_PAGES: u32 = 60;

#[test]
fn lefdef_citations_match_the_reference_texts() {
    let Some(dir) = lefdef_refs_dir() else {
        eprintln!("no local copy of the LEF/DEF references; set SC_LEFDEF_REFS to check them");
        return;
    };
    let mut docs = Vec::new();
    for (doc, file, date) in LEFDEF_TEXTS {
        let Ok(text) = std::fs::read_to_string(dir.join(file)) else {
            eprintln!(
                "{file} is missing in {}; skipping the citation check",
                dir.display()
            );
            return;
        };
        docs.push((*doc, lefdef_pages(&text, date)));
    }
    let mut checked = 0;
    for (format, inventory, _) in lefdef() {
        for item in parse_inventory(inventory).unwrap() {
            for part in item.reference.split("; ") {
                let Some((doc, rest)) = lefdef_doc(part) else {
                    continue;
                };
                let Some((_, pages)) = docs.iter().find(|(d, _)| *d == doc) else {
                    continue;
                };
                let rest = rest.strip_prefix('p').unwrap();
                let (page, heading) = rest.split_once(", ").unwrap();
                let page: u32 = page.parse().unwrap();
                let text = pages
                    .get(&page)
                    .unwrap_or_else(|| panic!("{format}: no page {page} in {item:?}"));
                // Every word of the name is on the cited page.
                for word in item.name.split_whitespace() {
                    let word = word.trim_matches(|c| c == '(' || c == ')');
                    if word.is_empty() || word == "*" {
                        continue;
                    }
                    assert!(
                        has_name(text, word),
                        "{format}: `{word}` is not on the page: {item:?}"
                    );
                }
                // The heading starts the section of the page: a line of its own on the page or
                // on one of the pages before it (a What's New heading may wrap).
                let before = |n: u32| page.saturating_sub(n)..=page;
                let found = if matches!(doc, LefDefDoc::New60 | LefDefDoc::New58) {
                    let near: String = pages.range(before(2)).map(|(_, t)| t.as_str()).collect();
                    squeeze(&near).contains(&squeeze(heading))
                } else {
                    pages
                        .range(before(MAX_SECTION_PAGES))
                        .any(|(_, t)| t.lines().any(|l| l.trim() == heading))
                };
                assert!(
                    found,
                    "{format}: the heading is not before the page: {item:?}"
                );
                checked += 1;
            }
        }
    }
    assert!(checked >= 650, "{checked}");
}
