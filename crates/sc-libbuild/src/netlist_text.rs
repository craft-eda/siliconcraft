//! The text of a netlist for `pass.run` and the pass tests: the header `sc.netlist 1`, the
//! library lines (`liberty`, `tech_lef`, `cell_lef`, paths relative to the text) and structural
//! Verilog. It is read into a database of its own (our Verilog reader and the library build) and
//! written back by our writer. The passes run in `sc_synth::host::run_netlist` on
//! [`NetlistText::db_mut`].
//! It lives here, a crate that may read files, because `sc-synth` may not (`[readers]` of
//! `xtask/layers.toml`) and both `pass.run` (`sc-cmd-pass`) and the pass cases of `sc-synth` read
//! it: one parser.

use sc_api::diag::{Code, Diagnostic};
use sc_db::Db;

use crate::codes::{LB0148, LB0149, LB0150};

/// A netlist read from text, in a database of its own.
pub struct NetlistText {
    db: Db,
    /// The library lines of the text, as read, for `print`.
    header: Vec<String>,
    /// The notes and warnings of the library build, the reader and the loader.
    notes: Vec<Diagnostic>,
}

fn line_error(code: Code, file: &str, line: usize, what: &str) -> Vec<Diagnostic> {
    vec![Diagnostic::new(
        code,
        format!("{file}, line {line}: {what}"),
    )]
}

/// The path of a library line: the rest of the line, with or without quotes.
fn line_path(rest: &str) -> &str {
    let t = rest.trim();
    t.strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(t)
}

/// What the library lines of a text give.
#[derive(Default)]
struct LibLines {
    liberty: Option<crate::SourceFile>,
    tech_lef: Option<crate::SourceFile>,
    cell_lefs: Vec<crate::SourceFile>,
    /// The line of the first library line, for the errors of the build.
    first_line: usize,
}

/// The header and the library lines of a text, and where the Verilog starts.
struct Head {
    lib: LibLines,
    /// The library lines as written, for `print`.
    header: Vec<String>,
    /// The byte offset of the first line after them.
    offset: usize,
    /// The line of the header line, counted from 1.
    header_line: usize,
}

/// The line `sc.netlist 1`: its line number (from 1) and the byte offset after it.
fn find_header(text: &str, file: &str) -> Result<(usize, usize), Vec<Diagnostic>> {
    let mut offset = 0usize;
    for (i, l) in text.split_inclusive('\n').enumerate() {
        offset += l.len();
        if l.trim().is_empty() {
            continue;
        }
        if l.trim() != "sc.netlist 1" {
            return Err(line_error(
                LB0148,
                file,
                i + 1,
                "the first line is not `sc.netlist 1`",
            ));
        }
        return Ok((i + 1, offset));
    }
    Err(line_error(LB0148, file, 1, "the text is empty"))
}

/// Reads the header line and the library lines. Lines end with `\n` or `\r\n`.
fn parse_head(text: &str, file: &str, base: &std::path::Path) -> Result<Head, Vec<Diagnostic>> {
    let (header_line, mut offset) = find_header(text, file)?;
    let mut lib = LibLines::default();
    let mut header = Vec::new();
    for (n, l) in text[offset..].split_inclusive('\n').enumerate() {
        let line = header_line + n + 1;
        let t = l.trim();
        if t.is_empty() {
            offset += l.len();
            continue;
        }
        let Some((key, rest)) = t.split_once(' ') else {
            break;
        };
        if !matches!(key, "liberty" | "tech_lef" | "cell_lef") {
            break;
        }
        let path = base.join(line_path(rest));
        let bytes = std::fs::read(&path).map_err(|e| {
            line_error(
                LB0149,
                file,
                line,
                &format!("cannot read `{}`: {e}", path.display()),
            )
        })?;
        let source = crate::SourceFile {
            path: path.display().to_string(),
            bytes,
        };
        let twice = || {
            line_error(
                LB0148,
                file,
                line,
                &format!("a second `{key}` line: the text has one"),
            )
        };
        match key {
            "liberty" if lib.liberty.is_some() => return Err(twice()),
            "liberty" => lib.liberty = Some(source),
            "tech_lef" if lib.tech_lef.is_some() => return Err(twice()),
            "tech_lef" => lib.tech_lef = Some(source),
            _ => lib.cell_lefs.push(source),
        }
        if lib.first_line == 0 {
            lib.first_line = line;
        }
        header.push(t.to_owned());
        offset += l.len();
    }
    Ok(Head {
        lib,
        header,
        offset,
        header_line,
    })
}

impl NetlistText {
    /// Reads a netlist text: the header `sc.netlist 1`, the library lines and structural
    /// Verilog. The library paths are relative to `base`. `file` names the text in the
    /// diagnostics. Lines end with `\n` or `\r\n`.
    ///
    /// # Errors
    /// `LB0148` for a header or library line that is wrong (a second `liberty` or `tech_lef`
    /// line, a missing one), `LB0149` for a file that cannot be read, `LB0150` for a library
    /// that does not load, the diagnostics of the library build, then those of the Verilog
    /// reader and loader. The notes of a read that succeeds are in [`NetlistText::notes`].
    pub fn read(
        text: &str,
        file: &str,
        base: &std::path::Path,
    ) -> Result<NetlistText, Vec<Diagnostic>> {
        let head = parse_head(text, file, base)?;
        let (Some(liberty), Some(tech_lef)) = (head.lib.liberty, head.lib.tech_lef) else {
            return Err(line_error(
                LB0148,
                file,
                head.header_line + 1,
                "a `liberty` line and a `tech_lef` line are needed",
            ));
        };
        let first_line = head.lib.first_line;
        let built = crate::build(
            &crate::LibInputs {
                liberty,
                tech_lef,
                cell_lefs: head.lib.cell_lefs,
            },
            "pass.netlist",
        )?;
        let mut notes = built.diags;
        let loaded = sc_db::LoadedLib {
            path: "pass.netlist".to_owned(),
            digest: built.digest,
            library: std::sync::Arc::new(built.library),
        };
        let libs = sc_db::LibSet::from_libraries("tt", vec![loaded]).map_err(|e| {
            line_error(
                LB0150,
                file,
                first_line,
                &format!("the library does not load: {e:?}"),
            )
        })?;
        let mut db = Db::new();
        let (netlist, d) = sc_verilog::read(&text.as_bytes()[head.offset..], file)?;
        notes.extend(d);
        let mut t = db.begin();
        t.set_libs(libs).map_err(|e| {
            line_error(
                LB0150,
                file,
                first_line,
                &format!("the library does not set: {e}"),
            )
        })?;
        let (_, d) = sc_io::verilog::load(&[netlist], None, &mut t)?;
        notes.extend(d);
        let _ = t.commit("pass.netlist");
        Ok(NetlistText {
            db,
            header: head.header,
            notes,
        })
    }

    /// Reads a netlist text that has no library lines: the header `sc.netlist 1` and structural
    /// Verilog, in a database that holds `libs` (a library set the caller built once, for the
    /// cases that share one). A library line in the text is an error, as the Verilog reader
    /// takes it for a module.
    ///
    /// # Errors
    /// `LB0148` for a wrong header, `LB0150` for a library set that does not set, then the
    /// diagnostics of the Verilog reader and loader.
    pub fn read_with_libs(
        text: &str,
        file: &str,
        libs: sc_db::LibSet,
    ) -> Result<NetlistText, Vec<Diagnostic>> {
        let (header_line, offset) = find_header(text, file)?;
        let mut db = Db::new();
        let (netlist, mut notes) = sc_verilog::read(&text.as_bytes()[offset..], file)?;
        let mut t = db.begin();
        t.set_libs(libs).map_err(|e| {
            line_error(
                LB0150,
                file,
                header_line,
                &format!("the library does not set: {e}"),
            )
        })?;
        let (_, d) = sc_io::verilog::load(&[netlist], None, &mut t)?;
        notes.extend(d);
        let _ = t.commit("pass.netlist");
        Ok(NetlistText {
            db,
            header: Vec::new(),
            notes,
        })
    }

    /// The notes and warnings of the read: the library build, the Verilog reader and the loader.
    /// The caller emits them; none is dropped here.
    #[must_use]
    pub fn notes(&self) -> &[Diagnostic] {
        &self.notes
    }

    /// The text of the netlist: the header and the Verilog of our own writer.
    ///
    /// # Errors
    /// The error of the writer (`VLG02xx`).
    pub fn print(&self) -> Result<String, Diagnostic> {
        let v = sc_io::verilog::write(&self.db.snapshot().design)?;
        let mut out = String::from("sc.netlist 1\n");
        for l in &self.header {
            out.push_str(l);
            out.push('\n');
        }
        out.push_str(&v);
        Ok(out)
    }

    /// The database of the text.
    #[must_use]
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// The database of the text, to run a pass on it.
    pub fn db_mut(&mut self) -> &mut Db {
        &mut self.db
    }

    /// The database of the text, by value (a netlist subject owns it while a pass runs).
    #[must_use]
    pub fn into_db(self) -> Db {
        self.db
    }
}
