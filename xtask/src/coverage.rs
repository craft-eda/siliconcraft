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
}

/// The formats with a reader, in output order.
pub const FORMATS: [Format; 2] = [
    Format {
        name: "Liberty",
        table: sc_io::liberty::CONSTRUCTS,
        inventory: sc_io::liberty::INVENTORY,
    },
    Format {
        name: "LEF",
        table: sc_io::lef::CONSTRUCTS,
        inventory: sc_io::lef::INVENTORY,
    },
];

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
    check(&FORMATS)
}

fn check(formats: &[Format]) -> Result<()> {
    let mut problems = Vec::new();
    for f in formats {
        let items = f.items()?;
        let r = report(f.table, &items);
        print!("{}", text(f.name, items.len(), &r));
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

fn counts_cells(c: &Counts) -> String {
    format!(
        "{} | {} | {} | {}",
        c.supported,
        c.ignored,
        c.error,
        c.total()
    )
}

/// The numbers of one format as plain text.
fn text(name: &str, entries: usize, r: &Report) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{name}: {entries} inventory entries, {} of them extra rows, {} with an unchecked context",
        r.extra.total(),
        r.unchecked
    );
    let line = |out: &mut String, label: &str, c: &Counts| {
        let _ = writeln!(
            out,
            "  {label:<28} supported {:>4}  ignored {:>4}  error {:>4}  total {:>4}",
            c.supported,
            c.ignored,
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
agree, not that the contexts match the reference: {} entries have a context that is not checked \
against a syntax list of the reference (it comes from the heading order of the manual, from a \
hand edit, or from the construct row), and their note column says so.\n",
        r.extra.total(),
        r.unchecked
    );
    out.push_str("| | Supported | Ignored (note) | Error | Total |\n|---|---|---|---|---|\n");
    let _ = writeln!(out, "| All | {} |", counts_cells(&r.total));
    let _ = writeln!(out, "| Extra rows | {} |\n", counts_cells(&r.extra));
    out.push_str("### By version\n\n");
    out.push_str(
        "| Version | Supported | Ignored (note) | Error | Total |\n|---|---|---|---|---|\n",
    );
    for (v, c) in &r.by_version {
        let _ = writeln!(out, "| {v} | {} |", counts_cells(c));
    }
    out.push_str("\n### By context\n\n");
    out.push_str(
        "| Context | Supported | Ignored (note) | Error | Total |\n|---|---|---|---|---|\n",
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
        for f in &FORMATS {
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
        };
        assert!(check(&[fixture("A\ttop\t1\tp\t\n")]).is_ok());
        assert!(check(&[fixture("A\ttop\t1\tp\t\nB\ttop\t1\tp\t\n")]).is_err());
        assert!(check(&[fixture("C\ttop\t1\tp\t\n")]).is_err());
        assert!(check(&[fixture("A\ttop\n")]).is_err());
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
}
