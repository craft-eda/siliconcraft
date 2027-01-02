//! Parser coverage as numbers: how many constructs of each published reference are supported,
//! ignored with a note or an error. The generated coverage pages show the same numbers.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use anyhow::{Context, Result, bail};
use craft_format::coverage::{
    Construct, Counts, Item, Report, Support, lookup, parse_inventory, report,
};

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
    /// The edition in a few words, for the overview. Empty to list the versions instead.
    pub edition: &'static str,
}

/// The formats with a reader, in output order.
pub const FORMATS: &[Format] = &[
    Format {
        name: "Liberty",
        table: craft_liberty::CONSTRUCTS,
        inventory: craft_liberty::INVENTORY,
        page: "liberty.md",
        title: "Liberty coverage",
        source: "craft_liberty::CONSTRUCTS",
        versions: craft_liberty::VERSIONS,
        writes: &[],
        reference: "Liberty User Guides and Reference Manual Suite R-2020.09. RM is the Reference Manual and UG1 is User Guide Volume 1; CCST, CCSN and CCSP are the CCS timing (3.4), noise (1.4) and power (5.0) characterization guides. Pages are the printed page numbers. A physical library file (UG2) is rejected with LIB0010 and not inventoried.",
        edition: "R-2020.09",
    },
    Format {
        name: "LEF",
        table: craft_lef::CONSTRUCTS,
        inventory: craft_lef::INVENTORY,
        page: "lef.md",
        title: "LEF coverage",
        source: "craft_lef::CONSTRUCTS",
        versions: craft_lef::VERSIONS,
        writes: &[],
        reference: "LEF/DEF Language Reference 6.0 (Product Version 6.0, April 2023). A construct that 6.0 removes or leaves out cites the 5.8 reference (March 2020), and the What's New documents of 6.0 and 5.8 give the version that adds or removes a construct. Pages are the printed page numbers. The reader accepts VERSION 5.7, 5.8 and 6.0.",
        edition: "6.0, reads 5.7 and 5.8",
    },
    Format {
        name: "SPEF",
        table: sc_spef::CONSTRUCTS,
        inventory: sc_spef::INVENTORY,
        page: "spef.md",
        title: "SPEF coverage",
        source: "sc_spef::CONSTRUCTS",
        versions: sc_spef::VERSIONS,
        writes: sc_spef::WRITES,
        reference: "The SPEF grammar of OpenSTA at the commit of `nix/opensta.nix` (`parasitics/SpefLex.ll`, `SpefParse.yy`, `SpefReader.cc`); IEEE Std 1481 is not held. Rows cite file and rule.",
        edition: "OpenSTA SPEF grammar",
    },
    Format {
        name: "SAIF",
        table: sc_saif::CONSTRUCTS,
        inventory: sc_saif::INVENTORY,
        page: "saif.md",
        title: "SAIF coverage",
        source: "sc_saif::CONSTRUCTS",
        versions: sc_saif::VERSIONS,
        writes: &[],
        reference: "IEEE Std 1801-2018, Annex I (Switching Activity Interchange Format), covering the backward, library forward and RTL forward files. Rows cite the clause, the syntax box and the printed page. Every keyword of Table I.1 and every syntax box has a row.",
        edition: "IEEE 1801-2018 Annex I",
    },
    Format {
        name: "OpenRCX rules",
        table: sc_rcx_rules::CONSTRUCTS,
        inventory: sc_rcx_rules::INVENTORY,
        page: "openrcx-rules.md",
        title: "OpenRCX rules coverage",
        source: "sc_rcx_rules::CONSTRUCTS",
        versions: sc_rcx_rules::VERSIONS,
        writes: &[],
        reference: "The rules reader of OpenRCX at the OpenROAD commit of `nix/openroad-rev.nix` (`src/rcx/src/extRCmodel.cpp`); the format has no published reference. Rows cite file and function.",
        edition: "OpenROAD 6556255d",
    },
    Format {
        name: "Interconnect model file",
        table: sc_rckit::CONSTRUCTS,
        inventory: sc_rckit::INVENTORY,
        page: "interconnect-model.md",
        title: "Interconnect model file coverage",
        source: "sc_rckit::CONSTRUCTS",
        versions: sc_rckit::VERSIONS,
        writes: sc_rckit::WRITES,
        reference: "The format is defined by this project; the design page has the layout. Rows cite the reading function of `sc-rcmodel`.",
        edition: "version 1",
    },
    Format {
        name: "Bookshelf",
        table: sc_bookshelf::CONSTRUCTS,
        inventory: sc_bookshelf::INVENTORY,
        page: "bookshelf.md",
        title: "Bookshelf coverage",
        source: "sc_bookshelf::CONSTRUCTS",
        versions: sc_bookshelf::VERSIONS,
        writes: sc_io::bookshelf::WRITTEN,
        reference: "",
        edition: "",
    },
    Format {
        name: "Route guides",
        table: sc_routefmt::guides::CONSTRUCTS,
        inventory: sc_routefmt::guides::INVENTORY,
        page: "guides.md",
        title: "Route guides coverage",
        source: "sc_routefmt::guides::CONSTRUCTS",
        versions: sc_routefmt::guides::VERSIONS,
        writes: &[],
        reference: "S. Mantik et al., ISPD 2018 Initial Detailed Routing Contest and Benchmarks, section 2.3.1.",
        edition: "",
    },
    Format {
        name: "Layer map (technology file)",
        table: sc_gds::CONSTRUCTS,
        inventory: sc_gds::INVENTORY,
        page: "gds-layer-map.md",
        title: "Layer map (technology file) coverage",
        source: "sc_gds::CONSTRUCTS",
        versions: sc_gds::VERSIONS,
        writes: &[],
        reference: "The KLayout technology files of the OpenROAD-flow-scripts platforms sky130hd (flow/platforms/sky130hd/sky130hd.lyt) and asap7 (flow/platforms/asap7/KLayout/asap7.lyt), pinned by nix/orfs.nix.",
        edition: "",
    },
    Format {
        name: "ISPD 2008 global routing",
        table: sc_routefmt::ispd08::CONSTRUCTS,
        inventory: sc_routefmt::ispd08::INVENTORY,
        page: "ispd08.md",
        title: "ISPD 2008 global routing coverage",
        source: "sc_routefmt::ispd08::CONSTRUCTS",
        versions: sc_routefmt::ispd08::VERSIONS,
        writes: sc_routefmt::ispd08::WRITTEN,
        reference: "ISPD 2008 Global Routing Contest page (Input/Output Format) and its evaluation script eval2008.pl.",
        edition: "",
    },
    Format {
        name: "ISPD 2024 global routing",
        table: sc_routefmt::ispd24::CONSTRUCTS,
        inventory: sc_routefmt::ispd24::INVENTORY,
        page: "ispd24.md",
        title: "ISPD 2024 global routing coverage",
        source: "sc_routefmt::ispd24::CONSTRUCTS",
        versions: sc_routefmt::ispd24::VERSIONS,
        writes: sc_routefmt::ispd24::WRITTEN,
        reference: "R. Liang et al., GPU/ML-Enhanced Large Scale Global Routing Contest, ISPD 2024: section 2 (the solution) and appendices A and B (the routing resource and the net files).",
        edition: "",
    },
    Format {
        name: "DEF",
        table: sc_def::CONSTRUCTS,
        inventory: sc_def::INVENTORY,
        page: "def.md",
        title: "DEF coverage",
        source: "sc_def::CONSTRUCTS",
        versions: sc_def::VERSIONS,
        writes: sc_io::def::WRITTEN,
        reference: "LEF/DEF Language Reference 6.0 (Product Version 6.0, April 2023). A construct that 6.0 removes or leaves out cites the 5.8 reference (March 2020), and the What's New documents of 6.0 and 5.8 give the version that adds or removes a construct. Pages are the printed page numbers. The reader accepts VERSION 5.7, 5.8 and 6.0.",
        edition: "6.0, reads 5.7 and 5.8",
    },
    Format {
        name: "Verilog netlist",
        table: craft_verilog::CONSTRUCTS,
        inventory: craft_verilog::INVENTORY,
        page: "verilog.md",
        title: "Verilog netlist coverage",
        source: "craft_verilog::CONSTRUCTS",
        versions: craft_verilog::VERSIONS,
        writes: sc_io::verilog::WRITTEN,
        reference: "IEEE Std 1800-2023. Clauses are cited as cl. with the printed page p. Every reserved keyword of Annex B, Table B.1 and every compiler directive of clause 22 has a row.",
        edition: "IEEE 1800-2023",
    },
    Format {
        name: "SDC",
        table: sc_sdc::CONSTRUCTS,
        inventory: sc_sdc::INVENTORY,
        page: "sdc.md",
        title: "SDC coverage",
        source: "sc_sdc::CONSTRUCTS",
        versions: sc_sdc::VERSIONS,
        writes: sc_sdc::WRITES,
        reference: "SDC 2.2 application note (June 2024). Pages are the printed page numbers. Every command of Tables 1 to 3 and of the SDC Syntax appendix has a row, with every argument the appendix lists for it.",
        edition: "SDC 2.2 (June 2024)",
    },
    Format {
        name: "SystemVerilog",
        table: craft_frontend::CONSTRUCTS,
        inventory: craft_frontend::INVENTORY,
        page: "systemverilog.md",
        title: "SystemVerilog coverage",
        source: "craft_frontend::CONSTRUCTS",
        versions: craft_frontend::VERSIONS,
        writes: &[],
        reference: "IEEE Std 1800-2023. Clauses are cited as cl. with the printed page p.",
        edition: "IEEE 1800-2023",
    },
    Format {
        name: "VHDL",
        table: craft_frontend::VHDL_CONSTRUCTS,
        inventory: craft_frontend::VHDL_INVENTORY,
        page: "vhdl.md",
        title: "VHDL coverage",
        source: "craft_frontend::VHDL_CONSTRUCTS",
        versions: craft_frontend::VHDL_VERSIONS,
        writes: &[],
        reference: "IEEE Std 1076-2008 (VHDL Language Reference Manual) and IEEE Std 1076.6-2004 (VHDL Register Transfer Level Synthesis). The table is for the VHDL of a mixed design, which the GHDL worker reads; [craft-downto](/crates/craft-downto/) has the one for a design of VHDL alone.",
        edition: "IEEE 1076-2008 / 1076.6-2004",
    },
    Format {
        name: "Tcl flow scripts",
        table: craft_tcl::CONSTRUCTS,
        inventory: craft_tcl::INVENTORY,
        page: "tcl.md",
        title: "Tcl flow scripts coverage",
        source: "craft_tcl::CONSTRUCTS",
        versions: craft_tcl::VERSIONS,
        writes: &[],
        reference: "The Tcl 8.6 manual, Tcl commands (TclCmd): one row per command page, the commands of the library page each on their own. A supported command comes from the command table of the interpreter (molt-forked, profile `full`) or from flow scripts; an error row gives APP1318 naming the command.",
        edition: "Tcl 8.6",
    },
    Format {
        name: "AIGER",
        table: craft_aiger::CONSTRUCTS,
        inventory: craft_aiger::INVENTORY,
        page: "aiger.md",
        title: "AIGER coverage",
        source: "craft_aiger::CONSTRUCTS",
        versions: craft_aiger::VERSIONS,
        writes: craft_aiger::WRITES,
        reference: "",
        edition: "",
    },
    Format {
        name: "BLIF",
        table: sc_blif::CONSTRUCTS,
        inventory: sc_blif::INVENTORY,
        page: "blif.md",
        title: "BLIF coverage",
        source: "sc_blif::CONSTRUCTS",
        versions: sc_blif::VERSIONS,
        writes: &[],
        reference: "Berkeley Logic Interchange Format (BLIF), University of California Berkeley, July 28, 1992. Rows with the version extra are commands that files of lsils/benchmarks have and the reference does not show.",
        edition: "1992-07-28",
    },
    Format {
        name: "VCD",
        table: craft_wave::CONSTRUCTS,
        inventory: craft_wave::INVENTORY,
        page: "vcd.md",
        title: "VCD coverage",
        source: "craft_wave::CONSTRUCTS",
        versions: craft_wave::VERSIONS,
        writes: &[],
        reference: "IEEE Std 1364-2005 clause 18 (value change dump files), four state format. The repository does not hold the text, so the clause numbers are from the published structure of the clause and are not checked against it, and no pages are given. Rows with the version extra are forms the clause does not show that the reader handles. The FST reader has no inventory.",
        edition: "IEEE 1364-2005 cl. 18",
    },
    Format {
        name: "UPF",
        table: sc_upf::CONSTRUCTS,
        inventory: sc_upf::INVENTORY,
        page: "upf.md",
        title: "UPF coverage",
        source: "sc_upf::CONSTRUCTS",
        versions: sc_upf::VERSIONS,
        writes: sc_upf::WRITES,
        reference: "IEEE Std 1801-2018. Every command of Clauses 6, 7 and 11.1 and of Annex D has a row, and every option has a row under its command. Rows cite the clause and the printed page.",
        edition: "IEEE 1801-2018",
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
    check(FORMATS)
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
        .filter(|i| i.version != craft_format::coverage::EXTRA && !f.versions.contains(&i.version))
        .map(|i| {
            format!(
                "{}: {}: {} cites version {}",
                f.name, i.context, i.name, i.version
            )
        })
        .collect()
}

/// The word and the definition of a support level. The page CSS colours the class
/// `cov-<word>`.
fn level(s: Support) -> (&'static str, &'static str) {
    match s {
        Support::Supported => ("supported", "The reader accepts the construct and uses it."),
        Support::Ignored => (
            "ignored",
            "The reader skips the construct with a note and a count. Skipping it cannot change a result.",
        ),
        Support::Warned => (
            "warned",
            "The reader skips the construct with a warning and a count. The result may differ, and a tracked issue says how.",
        ),
        Support::Error => (
            "error",
            "The reader rejects the construct with a diagnostic code.",
        ),
    }
}

const LEVELS: [Support; 4] = [
    Support::Supported,
    Support::Ignored,
    Support::Warned,
    Support::Error,
];

fn count_of(c: &Counts, s: Support) -> usize {
    match s {
        Support::Supported => c.supported,
        Support::Ignored => c.ignored,
        Support::Warned => c.warned,
        Support::Error => c.error,
    }
}

/// The status of a construct: a small square in the colour of the level, then the word. The
/// word carries the meaning; the colour is a second cue.
pub fn status(s: Support) -> String {
    let word = level(s).0;
    format!(
        "<span class=\"cov-status cov-{word}\"><span class=\"cov-mark\" aria-hidden=\"true\">\u{25a0}</span> {word}</span>"
    )
}

/// One hairline bar: a segment per non-empty level with widths in proportion to the counts. The
/// numbers are in the label, so the bar does not rely on colour.
pub fn bar(label: &str, c: &Counts) -> String {
    let mut out = format!(
        "<span class=\"cov-bar not-content\" role=\"img\" aria-label=\"{label}: {} supported, {} ignored, {} warned, {} error\">",
        c.supported, c.ignored, c.warned, c.error
    );
    for s in LEVELS {
        let n = count_of(c, s);
        if n > 0 {
            let _ = write!(
                out,
                "<span class=\"cov-seg cov-{}\" style=\"flex-grow:{n}\"></span>",
                level(s).0
            );
        }
    }
    out.push_str("</span>");
    out
}

/// The summary line under the bar of a page: the total, then each level with its count.
fn summary_line(c: &Counts) -> String {
    let mut out = format!(
        "<p class=\"cov-summary not-content\">{} constructs",
        c.total()
    );
    for (i, s) in LEVELS.into_iter().enumerate() {
        out.push_str(if i == 0 { ": " } else { " \u{b7} " });
        let _ = write!(
            out,
            "{} <span class=\"cov-n\">{}</span>",
            status(s),
            count_of(c, s)
        );
    }
    out.push_str("</p>");
    out
}

/// The definitions of the four levels, at the top of the overview. The format pages link to
/// its anchor.
pub fn level_definitions() -> String {
    let mut out = String::from("<dl id=\"levels\" class=\"cov-defs\">\n");
    for s in LEVELS {
        let _ = writeln!(out, "<dt>{}</dt>\n<dd>{}</dd>", status(s), level(s).1);
    }
    out.push_str("</dl>");
    out
}

/// The rows of `constructs` in `context` by support level.
pub fn row_counts(constructs: &[Construct], context: &str) -> Counts {
    let mut c = Counts::default();
    for row in constructs.iter().filter(|r| r.context == context) {
        match row.support {
            Support::Supported => c.supported += 1,
            Support::Ignored => c.ignored += 1,
            Support::Warned => c.warned += 1,
            Support::Error => c.error += 1,
        }
    }
    c
}

/// Plain text toggles that filter the construct table that follows them. The script of the
/// site wires them; the CSS hides them without it.
pub fn filter_toggles(c: &Counts) -> String {
    let mut out = String::from(
        "<div class=\"cov-filter not-content\" role=\"group\" aria-label=\"Show constructs by support\"><span>Show:</span> ",
    );
    let _ = write!(
        out,
        "<button type=\"button\" data-filter=\"all\" aria-pressed=\"true\">all <span class=\"cov-n\">{}</span></button>",
        c.total()
    );
    for s in LEVELS {
        let word = level(s).0;
        let _ = write!(
            out,
            " <span aria-hidden=\"true\">\u{b7}</span> <button type=\"button\" data-filter=\"{word}\" aria-pressed=\"false\">{word} <span class=\"cov-n\">{}</span></button>",
            count_of(c, s)
        );
    }
    out.push_str("</div>");
    out
}

/// The registered diagnostic codes.
pub fn known_codes() -> BTreeSet<&'static str> {
    sc_app::codes::registered()
        .iter()
        .flat_map(|k| k.codes.iter().flat_map(|t| t.iter()))
        .map(|c| c.code.as_str())
        .collect()
}

/// `text` with every registered code made a link to its anchor on the codes page.
pub fn link_codes(text: &str, known: &BTreeSet<&str>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    let flush = |out: &mut String, word: &mut String| {
        if known.contains(word.as_str()) {
            let _ = write!(out, "<a href=\"/reference/codes/#{word}\">{word}</a>");
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            word.push(ch);
        } else {
            flush(&mut out, &mut word);
            out.push(ch);
        }
    }
    flush(&mut out, &mut word);
    out
}

/// The slug of the page of `f`, as in its URL.
pub fn slug(f: &Format) -> &str {
    f.page.trim_end_matches(".md")
}

/// The edition of the reference that `f` cites, in a few words.
pub fn edition(f: &Format) -> String {
    if f.edition.is_empty() {
        f.versions.join(", ")
    } else {
        f.edition.to_owned()
    }
}

/// The header of a table of counts. The numbers are right-aligned.
fn counts_header(first: &str) -> String {
    format!(
        "| {first} | Supported | Ignored | Warned | Error | Total |\n|---|---:|---:|---:|---:|---:|\n"
    )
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
    let _ = writeln!(out, "{}\n", bar("All constructs", &r.total));
    let _ = writeln!(out, "{}\n", summary_line(&r.total));
    out.push_str(&counts_header(""));
    let _ = writeln!(out, "| All | {} |", counts_cells(&r.total));
    let _ = writeln!(out, "| Extra rows | {} |\n", counts_cells(&r.extra));
    out.push_str("### By version\n\n");
    out.push_str(&counts_header("Version"));
    for (v, c) in &r.by_version {
        let _ = writeln!(out, "| {v} | {} |", counts_cells(c));
    }
    out.push_str("\n### By context\n\n");
    out.push_str(&counts_header("Context"));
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
            support: craft_format::coverage::Support::Supported,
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
            edition: "",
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

    #[test]
    fn warned_rows_have_their_own_column() {
        let c = Counts {
            supported: 1,
            ignored: 0,
            warned: 1,
            error: 0,
        };
        assert_eq!(counts_cells(&c), "1 | 0 | 1 | 0 | 2");
    }

    #[test]
    fn the_sdc_inventory_matches_its_table_and_cites_only_2_2() {
        let f = FORMATS.iter().find(|f| f.name == "SDC").unwrap();
        let items = f.items().unwrap();
        assert_eq!(report(f.table, &items).problems(), Vec::<String>::new());
        assert_eq!(version_problems(f, &items), Vec::<String>::new());
        assert_eq!(f.versions, ["2.2"]);
        // The commands named by Table 3 are all there, at the page the note prints them on.
        for cmd in [
            "current_instance",
            "expr",
            "list",
            "set",
            "set_hierarchy_separator",
            "set_units",
        ] {
            let item = items
                .iter()
                .find(|i| i.context == "top" && i.name == cmd)
                .unwrap_or_else(|| panic!("{cmd}"));
            assert_eq!(item.version, "2.2", "{cmd}");
            assert!(item.reference.starts_with("p15 Table 3"), "{cmd}");
        }
    }

    #[test]
    fn sources_lists_every_version() {
        let table = [Construct {
            context: "c",
            name: "x*",
            support: craft_format::coverage::Support::Ignored,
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
                    row.is_some_and(|r| r.support == craft_format::coverage::Support::Supported),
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
                support: craft_format::coverage::Support::Supported,
                note: "",
            },
            Construct {
                context: "top",
                name: "B",
                support: craft_format::coverage::Support::Supported,
                note: "",
            },
        ];
        let with = crate::docs::coverage_page("T", "src", TABLE, &[], &[("top", "A")], "");
        assert!(with.contains("| Written |"));
        assert!(with.contains("| `A` | <span class=\"cov-status cov-supported\">"));
        let a = with.lines().find(|l| l.starts_with("| `A`")).unwrap();
        let b = with.lines().find(|l| l.starts_with("| `B`")).unwrap();
        assert!(a.contains("| yes |"));
        assert!(!b.contains("| yes |"));
        let without = crate::docs::coverage_page("T", "src", TABLE, &[], &[], "");
        assert!(!without.contains("Written"));
    }
}
