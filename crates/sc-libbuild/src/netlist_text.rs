//! The text of a netlist for `pass.run` and the pass tests: the header `sc.netlist 1`, the
//! library lines (`liberty`, `tech_lef`, `cell_lef`, paths relative to the text) and structural
//! Verilog. It is read into a database of its own (our Verilog reader and the library build) and
//! written back by our writer. The passes run in `sc_synth::host::run_netlist` on [`NetlistText::db_mut`].
//! It lives here, a crate that may read files, because `sc-synth` may not (`[readers]` of
//! `xtask/layers.toml`) and both `pass.run` (`sc-cmd-pass`) and the pass cases of `sc-synth` read
//! it: one parser.

use sc_api::diag::Diagnostic;
use sc_db::Db;

use crate::codes::LB0148;

/// A netlist read from text, in a database of its own.
pub struct NetlistText {
    db: Db,
    /// The library lines of the text, as read, for `print`.
    header: Vec<String>,
}

fn header_error(file: &str, line: usize, what: &str) -> Vec<Diagnostic> {
    vec![Diagnostic::new(
        LB0148,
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

impl NetlistText {
    /// Reads a netlist text: the header `sc.netlist 1`, the library lines and structural
    /// Verilog. The library paths are relative to `base`. `file` names the text in the
    /// diagnostics.
    ///
    /// # Errors
    /// `LB0148` for a header or library line that is wrong or a library that does not build,
    /// then the diagnostics of the Verilog reader and loader.
    pub fn read(
        text: &str,
        file: &str,
        base: &std::path::Path,
    ) -> Result<NetlistText, Vec<Diagnostic>> {
        let mut lines = text.lines().enumerate().peekable();
        let first = loop {
            match lines.next() {
                Some((_, l)) if l.trim().is_empty() => {}
                Some((i, l)) => break (i, l.trim()),
                None => return Err(header_error(file, 1, "the text is empty")),
            }
        };
        if first.1 != "sc.netlist 1" {
            return Err(header_error(
                file,
                first.0 + 1,
                "the first line is not `sc.netlist 1`",
            ));
        }
        let (mut liberty, mut tech, mut cells) = (None, None, Vec::new());
        let mut header = Vec::new();
        let mut verilog_from = text.len();
        while let Some(&(i, l)) = lines.peek() {
            let t = l.trim();
            let Some((key, rest)) = t.split_once(' ') else {
                if t.is_empty() {
                    lines.next();
                    continue;
                }
                break;
            };
            let slot = match key {
                "liberty" | "tech_lef" | "cell_lef" => key,
                _ => break,
            };
            let path = base.join(line_path(rest));
            let source = |p: &std::path::Path| -> Result<crate::SourceFile, Vec<Diagnostic>> {
                let bytes = std::fs::read(p).map_err(|e| {
                    header_error(file, i + 1, &format!("cannot read `{}`: {e}", p.display()))
                })?;
                Ok(crate::SourceFile {
                    path: p.display().to_string(),
                    bytes,
                })
            };
            match slot {
                "liberty" => liberty = Some(source(&path)?),
                "tech_lef" => tech = Some(source(&path)?),
                _ => cells.push(source(&path)?),
            }
            header.push(t.to_owned());
            lines.next();
        }
        if let Some(&(i, _)) = lines.peek() {
            // The byte offset of line `i`.
            verilog_from = text
                .lines()
                .take(i)
                .map(|l| l.len() + 1)
                .sum::<usize>()
                .min(text.len());
        }
        let (Some(liberty), Some(tech_lef)) = (liberty, tech) else {
            return Err(header_error(
                file,
                first.0 + 2,
                "a `liberty` line and a `tech_lef` line are needed",
            ));
        };
        let built = crate::build(
            &crate::LibInputs {
                liberty,
                tech_lef,
                cell_lefs: cells,
            },
            "pass.netlist",
        )?;
        let lib = sc_db::LoadedLib {
            path: "pass.netlist".to_owned(),
            digest: built.digest,
            library: std::sync::Arc::new(built.library),
        };
        let libs = sc_db::LibSet::from_libraries("tt", vec![lib])
            .map_err(|e| header_error(file, 1, &format!("the library does not load: {e:?}")))?;
        let mut db = Db::new();
        let mut diags = Vec::new();
        let (netlist, d) = sc_verilog::read(&text.as_bytes()[verilog_from..], file)?;
        diags.extend(d);
        let mut t = db.begin();
        t.set_libs(libs)
            .map_err(|e| header_error(file, 1, &format!("the library does not set: {e}")))?;
        sc_io::verilog::load(&[netlist], None, &mut t)?;
        let _ = t.commit("pass.netlist");
        Ok(NetlistText { db, header })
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
