//! Parser coverage as numbers: how many constructs of each published reference are supported,
//! ignored with a note or an error. The generated coverage pages show the same numbers.

use std::fmt::Write as _;

use anyhow::{Context, Result, bail};
use sc_io::coverage::{Construct, Counts, Item, Report, lookup, parse_inventory, report};

/// A format with a construct table and an inventory of its published reference.
pub struct Format {
    /// The name shown in output.
    pub name: &'static str,
    /// The construct table of the reader.
    pub table: &'static [Construct],
    /// The inventory text.
    pub inventory: &'static str,
    /// The file name of the generated reference page.
    pub page: &'static str,
    /// The title of the generated page.
    pub title: &'static str,
    /// The Rust path of the construct table, named on the page.
    pub source: &'static str,
    /// The versions of the reference that inventory entries may cite.
    pub versions: &'static [&'static str],
    /// The `(context, name)` of the Supported rows that the writer of the format emits. Empty
    /// for a read-only format. The page marks these rows in a "Written" column.
    pub writes: &'static [(&'static str, &'static str)],
    /// The edition of the reference that the inventory cites, named on the page. Empty if the
    /// version column says it.
    pub reference: &'static str,
}

/// The formats with a reader, in output order.
pub const FORMATS: &[Format] = &[
    Format {
        name: "Liberty",
        table: sc_io::liberty::CONSTRUCTS,
        inventory: sc_io::liberty::INVENTORY,
        page: "liberty.md",
        title: "Liberty coverage",
        source: "sc_io::liberty::CONSTRUCTS",
        versions: sc_io::liberty::VERSIONS,
        writes: &[],
        reference: "Liberty User Guides and Reference Manual Suite R-2020.09. RM is the Reference Manual and UG1 is User Guide Volume 1; pages are the printed page numbers.",
    },
    Format {
        name: "LEF",
        table: sc_io::lef::CONSTRUCTS,
        inventory: sc_io::lef::INVENTORY,
        page: "lef.md",
        title: "LEF coverage",
        source: "sc_io::lef::CONSTRUCTS",
        versions: sc_io::lef::VERSIONS,
        writes: &[],
        reference: "",
    },
    Format {
        name: "Bookshelf",
        table: sc_io::bookshelf::CONSTRUCTS,
        inventory: sc_io::bookshelf::INVENTORY,
        page: "bookshelf.md",
        title: "Bookshelf coverage",
        source: "sc_io::bookshelf::CONSTRUCTS",
        versions: sc_io::bookshelf::VERSIONS,
        writes: sc_io::bookshelf::WRITTEN,
        reference: "",
    },
    Format {
        name: "DEF",
        table: sc_io::def::CONSTRUCTS,
        inventory: sc_io::def::INVENTORY,
        page: "def.md",
        title: "DEF coverage",
        source: "sc_io::def::CONSTRUCTS",
        versions: sc_io::def::VERSIONS,
        writes: sc_io::def::WRITTEN,
        reference: "",
    },
    Format {
        name: "Verilog",
        table: sc_io::verilog::CONSTRUCTS,
        inventory: sc_io::verilog::INVENTORY,
        page: "verilog.md",
        title: "Verilog coverage",
        source: "sc_io::verilog::CONSTRUCTS",
        versions: sc_io::verilog::VERSIONS,
        writes: sc_io::verilog::WRITTEN,
        reference: "IEEE Std 1800-2023. Clauses are cited as cl. with the printed page p. Every reserved keyword of Annex B, Table B.1 and every compiler directive of clause 22 has a row.",
    },
    Format {
        name: "AIGER",
        table: sc_bit::aiger::CONSTRUCTS,
        inventory: sc_bit::aiger::INVENTORY,
        page: "aiger.md",
        title: "AIGER coverage",
        source: "sc_bit::aiger::CONSTRUCTS",
        versions: sc_bit::aiger::VERSIONS,
        writes: sc_bit::aiger::WRITES,
        reference: "",
    },
];

/// A reader with a construct table but no inventory of a published reference. Its coverage page
/// says so and has no version or reference columns.
pub struct TableOnly {
    /// The name shown in output.
    pub name: &'static str,
    /// The construct table of the reader.
    pub table: &'static [Construct],
    /// The file name of the generated reference page.
    pub page: &'static str,
    /// The title of the generated page.
    pub title: &'static str,
    /// The Rust path of the construct table, named on the page.
    pub source: &'static str,
    /// The published reference that has no inventory yet, named on the page.
    pub reference: &'static str,
    /// The issue that tracks the missing inventory.
    pub issue: u32,
    /// The `(context, name)` of the Supported rows that the writer of the format emits.
    pub writes: &'static [(&'static str, &'static str)],
}

/// The readers without an inventory, in output order.
pub const TABLE_ONLY: &[TableOnly] = &[TableOnly {
    name: "SDC",
    table: sc_io::sdc::CONSTRUCTS,
    page: "sdc.md",
    title: "SDC coverage",
    source: "sc_io::sdc::CONSTRUCTS",
    reference: "SDC 2.1",
    issue: 135,
    writes: &[],
}];

/// Rows per class: all, and per context in table order.
pub fn table_counts(table: &[Construct]) -> (Counts, Vec<(&'static str, Counts)>) {
    let mut all = Counts::default();
    let mut ctxs: Vec<(&'static str, Counts)> = Vec::new();
    for c in table {
        let i = ctxs
            .iter()
            .position(|(n, _)| *n == c.context)
            .unwrap_or_else(|| {
                ctxs.push((c.context, Counts::default()));
                ctxs.len() - 1
            });
        for counts in [&mut all, &mut ctxs[i].1] {
            match c.support {
                sc_io::coverage::Support::Supported => counts.supported += 1,
                sc_io::coverage::Support::Ignored => counts.ignored += 1,
                sc_io::coverage::Support::Warned => counts.warned += 1,
                sc_io::coverage::Support::Error => counts.error += 1,
            }
        }
    }
    (all, ctxs)
}

/// The numbers of a table-only reader as plain text.
fn table_text(t: &TableOnly) -> String {
    let (all, ctxs) = table_counts(t.table);
    let mut out = format!(
        "{}: {} table rows, not checked against a reference\n",
        t.name,
        all.total()
    );
    let mut line = |label: &str, c: &Counts| {
        let _ = writeln!(
            out,
            "  {label:<28} supported {:>4}  ignored {:>4}  warned {:>4}  error {:>4}  total {:>4}",
            c.supported,
            c.ignored,
            c.warned,
            c.error,
            c.total()
        );
    };
    line("all", &all);
    for (ctx, c) in &ctxs {
        line(&format!("  {ctx}"), c);
    }
    out
}

impl Format {
    /// The parsed inventory.
    pub fn items(&self) -> Result<Vec<Item<'static>>> {
        parse_inventory(self.inventory)
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("{} inventory", self.name))
    }
}

/// Prints the numbers of every format. Fails if an inventory entry has no row or a row has
/// no inventory entry.
pub fn run() -> Result<()> {
    check(FORMATS)?;
    let mut problems = Vec::new();
    for t in TABLE_ONLY {
        print!("{}", table_text(t));
        problems.extend(table_only_problems(t));
    }
    if problems.is_empty() {
        return Ok(());
    }
    for p in &problems {
        eprintln!("{p}");
    }
    bail!("{} coverage problems", problems.len())
}

/// The problems of a table-only format: a repeated row, and a written construct that is not a
/// Supported row.
fn table_only_problems(t: &TableOnly) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for r in t.table {
        if !seen.insert((r.context, r.name)) {
            problems.push(format!(
                "{}: {} {} is a repeated row",
                t.name, r.context, r.name
            ));
        }
    }
    for (ctx, name) in t.writes {
        let supported = t.table.iter().any(|r| {
            r.context == *ctx && r.name == *name && r.support == sc_io::coverage::Support::Supported
        });
        if !supported {
            problems.push(format!("{}: {ctx} {name} is not a Supported row", t.name));
        }
    }
    problems
}

fn check(formats: &[Format]) -> Result<()> {
    let mut problems = Vec::new();
    for f in formats {
        let items = f.items()?;
        let r = report(f.table, &items);
        print!("{}", text(f.name, items.len(), &r));
        problems.extend(version_problems(f, &items));
        problems.extend(r.problems().into_iter().map(|p| format!("{}: {p}", f.name)));
    }
    if problems.is_empty() {
        return Ok(());
    }
    for p in &problems {
        eprintln!("{p}");
    }
    bail!("{} coverage problems", problems.len())
}

/// The inventory entries that cite a version the format does not list.
fn version_problems(f: &Format, items: &[Item<'_>]) -> Vec<String> {
    items
        .iter()
        .filter(|i| i.version != sc_io::coverage::EXTRA && !f.versions.contains(&i.version))
        .map(|i| {
            format!(
                "{}: {}: {} cites version {}",
                f.name, i.context, i.name, i.version
            )
        })
        .collect()
}

pub fn counts_cells(c: &Counts) -> String {
    format!(
        "{} | {} | {} | {} | {}",
        c.supported,
        c.ignored,
        c.warned,
        c.error,
        c.total()
    )
}

/// The numbers of one format as plain text.
fn text(name: &str, entries: usize, r: &Report) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{name}: {entries} inventory entries, {} of them extra rows, {} with a context not shown in the reference",
        r.extra.total(),
        r.not_shown
    );
    let line = |out: &mut String, label: &str, c: &Counts| {
        let _ = writeln!(
            out,
            "  {label:<28} supported {:>4}  ignored {:>4}  warned {:>4}  error {:>4}  total {:>4}",
            c.supported,
            c.ignored,
            c.warned,
            c.error,
            c.total()
        );
    };
    line(&mut out, "all", &r.total);
    out.push_str("  by version\n");
    for (v, c) in &r.by_version {
        line(&mut out, &format!("  {v}"), c);
    }
    out.push_str("  by context\n");
    for (ctx, c) in &r.by_context {
        line(&mut out, &format!("  {ctx}"), c);
    }
    out
}

/// The summary tables of the coverage page: counts per class, per version and per context.
pub fn summary_markdown(entries: usize, r: &Report) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "The inventory lists {entries} constructs of the published references; {} of them are \
extra rows that the table keeps on purpose. Every inventory entry has a row in the same context \
and every row has an inventory entry; CI checks both. That shows the table and the inventory \
agree. Every context was checked against the syntax lists of the reference. {} entries have a \
context that the reference does not show, and their note column says so.\n",
        r.extra.total(),
        r.not_shown
    );
    out.push_str(
        "| | Supported | Ignored (note) | Warned | Error | Total |\n|---|---|---|---|---|---|\n",
    );
    let _ = writeln!(out, "| All | {} |", counts_cells(&r.total));
    let _ = writeln!(out, "| Extra rows | {} |\n", counts_cells(&r.extra));
    out.push_str("### By version\n\n");
    out.push_str(
        "| Version | Supported | Ignored (note) | Warned | Error | Total |\n|---|---|---|---|---|---|\n",
    );
    for (v, c) in &r.by_version {
        let _ = writeln!(out, "| {v} | {} |", counts_cells(c));
    }
    out.push_str("\n### By context\n\n");
    out.push_str(
        "| Context | Supported | Ignored (note) | Warned | Error | Total |\n|---|---|---|---|---|---|\n",
    );
    for (ctx, c) in &r.by_context {
        let _ = writeln!(out, "| {ctx} | {} |", counts_cells(c));
    }
    out.push('\n');
    out
}

/// The version and reference of the inventory entries that map to `row`, for the coverage page.
pub fn sources(table: &[Construct], items: &[Item<'_>], row: &Construct) -> (String, String) {
    let hits: Vec<&Item<'_>> = items
        .iter()
        .filter(|i| lookup(table, i.context, i.name).is_some_and(|r| std::ptr::eq(r, row)))
        .collect();
    let Some(first) = hits.first() else {
        return (String::new(), String::new());
    };
    let mut versions: Vec<&str> = hits.iter().map(|i| i.version).collect();
    versions.sort_unstable();
    versions.dedup();
    let more = hits.len() - 1;
    let reference = if more == 0 {
        first.reference.to_owned()
    } else {
        format!("{} (and {more} more)", first.reference)
    };
    (versions.join(", "), reference)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inventories_match_the_tables() {
        for f in FORMATS {
            let items = f.items().unwrap();
            assert_eq!(report(f.table, &items).problems(), Vec::<String>::new());
        }
    }

    #[test]
    fn text_shows_the_classes() {
        let f = &FORMATS[1];
        let items = f.items().unwrap();
        let t = text(f.name, items.len(), &report(f.table, &items));
        assert!(t.starts_with("LEF: "));
        assert!(t.contains("supported"));
        assert!(t.contains("by context"));
        assert!(t.contains("  top"));
    }

    #[test]
    fn run_fails_on_a_drifting_inventory() {
        const TABLE: &[Construct] = &[Construct {
            context: "top",
            name: "A",
            support: sc_io::coverage::Support::Supported,
            note: "",
        }];
        let fixture = |inventory| Format {
            name: "T",
            table: TABLE,
            inventory,
            page: "t.md",
            title: "T coverage",
            source: "TABLE",
            versions: &["1"],
            writes: &[],
            reference: "",
        };
        assert!(check(&[fixture("A\ttop\t1\tp\t\n")]).is_ok());
        assert!(check(&[fixture("A\ttop\t1\tp\t\nB\ttop\t1\tp\t\n")]).is_err());
        assert!(check(&[fixture("C\ttop\t1\tp\t\n")]).is_err());
        assert!(check(&[fixture("A\ttop\n")]).is_err());
        let other = fixture("A\ttop\t2\tp\t\n");
        assert!(check(std::slice::from_ref(&other)).is_err());
        assert_eq!(
            version_problems(&other, &other.items().unwrap()),
            ["T: top: A cites version 2"]
        );
    }

    static WARNED_TABLE: [Construct; 2] = [
        Construct {
            context: "top",
            name: "a",
            support: sc_io::coverage::Support::Supported,
            note: "",
        },
        Construct {
            context: "top",
            name: "w",
            support: sc_io::coverage::Support::Warned,
            note: "gap (#1)",
        },
    ];

    #[test]
    fn warned_rows_have_their_own_column() {
        let (all, ctxs) = table_counts(&WARNED_TABLE);
        assert_eq!(
            (all.supported, all.ignored, all.warned, all.error),
            (1, 0, 1, 0)
        );
        assert_eq!(ctxs[0].1.warned, 1);
        assert_eq!(counts_cells(&all), "1 | 0 | 1 | 0 | 2");
        let page = crate::docs::table_only_page("T coverage", "t", &WARNED_TABLE, &[], "R", 1);
        assert!(
            page.contains("| `w` | warned (optimistic) | gap (#1) |"),
            "{page}"
        );
        assert!(page.contains("| Supported | Ignored (note) | Warned | Error | Total |"));
        assert!(page.contains("| All | 1 | 0 | 1 | 0 | 2 |"), "{page}");
    }

    #[test]
    fn table_only_text_counts_rows() {
        let t = table_text(&TABLE_ONLY[0]);
        assert!(t.starts_with("SDC: "));
        assert!(t.contains("  set_false_path"));
        let (all, ctxs) = table_counts(TABLE_ONLY[0].table);
        assert_eq!(all.total(), TABLE_ONLY[0].table.len());
        assert_eq!(
            ctxs.iter().map(|(_, c)| c.total()).sum::<usize>(),
            all.total()
        );
    }

    static TABLE: [Construct; 3] = [
        Construct {
            context: "c",
            name: "a",
            support: sc_io::coverage::Support::Supported,
            note: "",
        },
        Construct {
            context: "c",
            name: "a",
            support: sc_io::coverage::Support::Supported,
            note: "",
        },
        Construct {
            context: "c",
            name: "b",
            support: sc_io::coverage::Support::Error,
            note: "n",
        },
    ];

    #[test]
    fn table_only_problems_find_repeats_and_unsupported_writes() {
        assert_eq!(table_only_problems(&TABLE_ONLY[0]), Vec::<String>::new());
        let t = TableOnly {
            name: "T",
            table: &TABLE,
            page: "t.md",
            title: "T coverage",
            source: "t",
            reference: "R",
            issue: 1,
            writes: &[("c", "b"), ("c", "a")],
        };
        assert_eq!(
            table_only_problems(&t),
            ["T: c a is a repeated row", "T: c b is not a Supported row"]
        );
    }

    #[test]
    fn sources_lists_every_version() {
        let table = [Construct {
            context: "c",
            name: "x*",
            support: sc_io::coverage::Support::Ignored,
            note: "",
        }];
        let text = "x1\tc\t5.7\tp1\t\nx2\tc\t6.0\tp2\t\nx3\tc\t5.7\tp3\t\n";
        let items = parse_inventory(text).unwrap();
        let (v, r) = sources(&table, &items, &table[0]);
        assert_eq!(v, "5.7, 6.0");
        assert_eq!(r, "p1 (and 2 more)");
    }

    #[test]
    fn written_rows_are_supported() {
        for f in FORMATS {
            for (ctx, name) in f.writes {
                let row = f
                    .table
                    .iter()
                    .find(|r| r.context == *ctx && r.name == *name);
                assert!(
                    row.is_some_and(|r| r.support == sc_io::coverage::Support::Supported),
                    "{}: {ctx} {name} is not a Supported row",
                    f.name
                );
            }
        }
    }

    #[test]
    fn written_column_marks_rows() {
        const TABLE: &[Construct] = &[
            Construct {
                context: "top",
                name: "A",
                support: sc_io::coverage::Support::Supported,
                note: "",
            },
            Construct {
                context: "top",
                name: "B",
                support: sc_io::coverage::Support::Supported,
                note: "",
            },
        ];
        let with = crate::docs::coverage_page("T", "src", TABLE, &[], &[("top", "A")], "");
        assert!(with.contains("| Written |"));
        assert!(with.contains("| `A` | supported |"));
        let a = with.lines().find(|l| l.starts_with("| `A`")).unwrap();
        let b = with.lines().find(|l| l.starts_with("| `B`")).unwrap();
        assert!(a.contains("| yes |"));
        assert!(!b.contains("| yes |"));
        let without = crate::docs::coverage_page("T", "src", TABLE, &[], &[], "");
        assert!(!without.contains("Written"));
    }
}
