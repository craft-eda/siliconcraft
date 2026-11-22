//! `include_file` (User Guide Volume 1 R-2020.09, p31): the reader asks a resolver of the
//! caller for the file and reads its statements at the place of the statement. The libraries
//! are written by hand; the resolver is a map of names to texts.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sc_api::diag::{Diagnostic, Location};
use sc_liberty::{self as liberty, Includes, Library};

/// Names and texts. A name is its own path; `up/x` and `x` are two names of one file `x`.
#[derive(Default)]
struct Files {
    files: HashMap<String, String>,
    opened: Vec<String>,
}

impl Files {
    fn new(files: &[(&str, &str)]) -> Self {
        Files {
            files: files
                .iter()
                .map(|(n, t)| ((*n).to_owned(), (*t).to_owned()))
                .collect(),
            opened: Vec::new(),
        }
    }
}

impl Includes for Files {
    fn open(&mut self, _from: &Path, name: &str) -> Result<(PathBuf, Arc<str>), String> {
        self.opened.push(name.to_owned());
        let key = name.strip_prefix("up/").unwrap_or(name);
        match self.files.get(key) {
            Some(t) => Ok((PathBuf::from(key), Arc::from(t.as_str()))),
            None => Err(format!("no file `{key}` in the test folder")),
        }
    }
}

fn read_with(main: &str, files: &mut Files) -> Result<(Library, Vec<Diagnostic>), Vec<Diagnostic>> {
    liberty::read_with(main.as_bytes(), "main.lib", files)
}

fn files_of(d: &Diagnostic) -> Vec<(&str, u32, u32)> {
    d.locations
        .iter()
        .filter_map(|l| match l {
            Location::Span { file, start, end } => Some((file.as_str(), *start, *end)),
            Location::Object { .. } => None,
        })
        .collect()
}

const CELL_B: &str = "cell (b) { area : 2.0; pin (z) { direction : output; } }";

#[test]
fn an_included_cell_reads_as_if_inline() {
    let main = "library (l) { delay_model : table_lookup;\n  cell (a) { area : 1.0; }\n  include_file (b.lib);\n}";
    let inline = format!(
        "library (l) {{ delay_model : table_lookup; cell (a) {{ area : 1.0; }} {CELL_B} }}"
    );
    let (lib, d) = read_with(main, &mut Files::new(&[("b.lib", CELL_B)])).unwrap();
    assert!(d.is_empty(), "{d:?}");
    let (want, _) = liberty::read(inline.as_bytes(), "i.lib").unwrap();
    let names = |l: &Library| l.cells.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&lib), ["a", "b"]);
    assert_eq!(names(&lib), names(&want));
    assert_eq!(lib.cells[1].area, want.cells[1].area);
    assert_eq!(lib.cells[1].pins[0].name, "z");
}

#[test]
fn spans_of_an_included_cell_point_into_the_included_file() {
    let inc = format!("\n\n   {CELL_B}\n");
    let main = "library (l) { include_file (b.lib); }";
    let (lib, _) = read_with(main, &mut Files::new(&[("b.lib", &inc)])).unwrap();
    // A span of the model is an offset into the main file and the included files joined.
    let (file, span) = lib.locate("main.lib", lib.cells[0].span);
    assert_eq!(file, "b.lib");
    assert_eq!(
        &inc[span.start as usize..span.end as usize]
            .split('{')
            .next()
            .unwrap(),
        &"cell (b) "
    );
    assert_eq!(lib.includes.len(), 1);
    let i = &lib.includes[0];
    assert_eq!(
        (i.name.as_str(), i.path.as_str(), i.from.as_str()),
        ("b.lib", "b.lib", "main.lib")
    );
    assert_eq!((i.base as usize, i.len as usize), (main.len(), inc.len()));
    let (file, span) = lib.locate("main.lib", i.span);
    assert_eq!(file, "main.lib");
    assert_eq!(
        &main[span.start as usize..span.end as usize],
        "include_file (b.lib);"
    );
}

#[test]
fn spans_of_two_included_files_and_the_main_file_are_told_apart() {
    let main =
        "library (l) { cell (m) { area : 1.0; } include_file (b.lib); include_file (c.lib); }";
    let b = "cell (b) { area : 2.0; }";
    let c = "\n\n\ncell (c) { area : 3.0; }";
    let (lib, _) = read_with(main, &mut Files::new(&[("b.lib", b), ("c.lib", c)])).unwrap();
    let text = |name: &str| match name {
        "main.lib" => main,
        "b.lib" => b,
        _ => c,
    };
    for cell in &lib.cells {
        let (file, span) = lib.locate("main.lib", cell.span);
        let want = format!("cell ({}) ", cell.name);
        assert_eq!(
            text(file)[span.start as usize..span.end as usize]
                .split('{')
                .next()
                .unwrap(),
            want,
            "{file}"
        );
    }
    let files: Vec<_> = lib
        .cells
        .iter()
        .map(|c| lib.locate("main.lib", c.span).0)
        .collect();
    assert_eq!(files, ["main.lib", "b.lib", "c.lib"]);
}

#[test]
fn an_include_in_a_cell_is_read() {
    let main = "library (l) { delay_model : table_lookup; cell (a) { area : 1.0; include_file (pins.lib); } }";
    let pins = "pin (x) { direction : input; capacitance : 0.5; }";
    let mut files = Files::new(&[("pins.lib", pins)]);
    let (lib, d) = read_with(main, &mut files).unwrap();
    assert!(d.is_empty(), "{d:?}");
    let pins: Vec<_> = lib.cells[0].pins.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(pins, ["x"]);
}

#[test]
fn a_nested_include_is_lib0026_and_names_both_files() {
    let main = "library (l) { delay_model : table_lookup; cell (a) { area : 1.0; include_file (pins.lib); } }";
    let pins = "pin (x) { direction : input; } include_file (more.lib);";
    let more = "pin (y) { direction : output; }";
    let mut files = Files::new(&[("pins.lib", pins), ("more.lib", more)]);
    let d = read_with(main, &mut files).unwrap_err();
    let e = d.iter().find(|d| d.code() == liberty::LIB0026).unwrap();
    assert_eq!(
        e.message,
        "`include_file (more.lib)` in `pins.lib`: an included file cannot include a file \
         (`pins.lib` is included by `main.lib`)"
    );
    assert_eq!(e.severity(), sc_api::diag::Severity::Error);
    assert_eq!(files_of(e)[0].0, "pins.lib");
    assert_eq!(files.opened, ["pins.lib"], "the nested file is not opened");
}

#[test]
fn a_diagnostic_of_an_included_file_names_that_file() {
    let inc = "cell (b) {\n  area : oops;\n}";
    let main = "library (l) {\n include_file (b.lib);\n}";
    let d = read_with(main, &mut Files::new(&[("b.lib", inc)])).unwrap_err();
    let bad: Vec<_> = d.iter().filter(|d| d.code() == liberty::LIB0007).collect();
    assert_eq!(bad.len(), 1, "{d:?}");
    let [(file, start, end)] = files_of(bad[0])[..] else {
        panic!("{:?}", bad[0].locations)
    };
    assert_eq!(file, "b.lib");
    assert_eq!(&inc[start as usize..end as usize], "area : oops;");
}

#[test]
fn a_folded_note_of_an_included_file_names_that_file() {
    let inc = "cell (b) { area : 1.0; vhdl_name : \"B\"; }";
    let main = "library (l) { cell (a) { vhdl_name : \"A\"; } include_file (b.lib); }";
    let (_, d) = read_with(main, &mut Files::new(&[("b.lib", inc)])).unwrap();
    let notes: Vec<_> = d.iter().filter(|d| d.code() == liberty::LIB0005).collect();
    let mut at: Vec<_> = notes
        .iter()
        .map(|d| (files_of(d)[0].0, d.payload["count"].as_u64()))
        .collect();
    at.sort_unstable();
    assert_eq!(at, [("b.lib", Some(1)), ("main.lib", Some(1))], "{d:?}");
}

#[test]
fn a_missing_include_is_lib0019_with_name_and_reason() {
    let main = "library (l) { include_file (gone.lib); }";
    let d = read_with(main, &mut Files::default()).unwrap_err();
    let e = d.iter().find(|d| d.code() == liberty::LIB0019).unwrap();
    assert_eq!(
        e.message,
        "cannot open include file `gone.lib` of `main.lib`: no file `gone.lib` in the test folder"
    );
    let [(file, start, end)] = files_of(e)[..] else {
        panic!()
    };
    assert_eq!(
        &main[start as usize..end as usize],
        "include_file (gone.lib);"
    );
    assert_eq!(file, "main.lib");
}

#[test]
fn the_main_file_included_again_is_lib0020_and_names_the_chain() {
    let main = "library (l) { include_file (main.lib); }";
    let d = read_with(main, &mut Files::new(&[("main.lib", main)])).unwrap_err();
    let e = d.iter().find(|d| d.code() == liberty::LIB0020).unwrap();
    assert_eq!(
        e.message,
        "include cycle: main.lib -> main.lib (`include_file (main.lib)` in `main.lib`)"
    );
    assert_eq!(files_of(e)[0].0, "main.lib");
}

#[test]
fn the_main_file_included_by_another_name_is_a_cycle() {
    let main = "library (l) { include_file (up/main.lib); }";
    let d = read_with(main, &mut Files::new(&[("main.lib", main)])).unwrap_err();
    assert!(d.iter().any(|d| d.code() == liberty::LIB0020), "{d:?}");
}

#[test]
fn the_same_file_included_twice_is_not_a_cycle() {
    let main = "library (l) { delay_model : table_lookup; cell (a) { include_file (p.lib); } cell (b) { include_file (p.lib); } }";
    let (lib, d) = read_with(
        main,
        &mut Files::new(&[("p.lib", "pin (x) { direction : input; }")]),
    )
    .unwrap();
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(lib.cells[0].pins.len() + lib.cells[1].pins.len(), 2);
    assert_eq!(lib.includes.len(), 2);
}

#[test]
fn includes_past_the_cap_stop_at_the_cap() {
    let main = format!("library (l) {{ {} }}", "include_file (f);".repeat(4100));
    let mut files = Files::new(&[("f", "")]);
    let d = read_with(&main, &mut files).unwrap_err();
    assert!(d.iter().any(|d| d.code() == liberty::LIB0023), "{d:?}");
    assert_eq!(files.opened.len(), 4096);
}

#[test]
fn included_text_past_the_cap_is_lib0025() {
    // One 32 MiB file included again and again: the ninth statement is over the cap of 256 MiB.
    let big = format!("/*{}*/", " ".repeat((32 << 20) - 4));
    assert_eq!(big.len(), 32 << 20);
    let main = format!("library (l) {{ {} }}", "include_file (big);".repeat(10));
    let mut files = Files::new(&[("big", &big)]);
    let d = read_with(&main, &mut files).unwrap_err();
    let e: Vec<_> = d.iter().filter(|d| d.code() == liberty::LIB0025).collect();
    assert_eq!(e.len(), 1, "{d:?}");
    assert_eq!(
        e[0].message,
        "`include_file (big)` in `main.lib`: the included text of a read is at most 268435456 \
         bytes, and it and the main file together at most 4294967295; `big` has 33554432 bytes"
    );
    assert_eq!(e[0].severity(), sc_api::diag::Severity::Error);
    assert_eq!(
        files.opened.len(),
        9,
        "the ninth statement is refused, the tenth never read"
    );
}

#[test]
fn notes_of_a_file_included_twice_are_folded_per_path() {
    let main =
        "library (l) { delay_model : table_lookup; include_file (p.lib); include_file (p.lib); }";
    let p = "technology : cmos;";
    let (_, d) = read_with(main, &mut Files::new(&[("p.lib", p)])).unwrap();
    let notes: Vec<_> = d.iter().filter(|d| d.code() == liberty::LIB0005).collect();
    assert_eq!(notes.len(), 1, "{d:?}");
    assert_eq!(notes[0].payload["count"], 2);
    let [(file, start, end)] = files_of(notes[0])[..] else {
        panic!("{:?}", notes[0].locations)
    };
    assert_eq!(file, "p.lib");
    assert_eq!(&p[start as usize..end as usize], "technology : cmos;");
}

#[test]
fn read_without_a_resolver_refuses_include_file() {
    let d = liberty::read(b"library (l) { include_file (b.lib); }", "main.lib").unwrap_err();
    let e = d.iter().find(|d| d.code() == liberty::LIB0022).unwrap();
    assert_eq!(
        e.message,
        "`include_file (b.lib)` in `main.lib`: this read has no resolver for include files"
    );
}

#[test]
fn an_include_where_the_reference_has_none_is_an_unknown_construct() {
    let main = "library (l) { delay_model : table_lookup; cell (a) { pin (p) { include_file (b.lib); } } }";
    let mut files = Files::new(&[("b.lib", "direction : input;")]);
    let (_, d) = read_with(main, &mut files).unwrap();
    assert!(files.opened.is_empty(), "no file is opened");
    let w = d.iter().find(|d| d.code() == liberty::LIB0006).unwrap();
    assert_eq!(w.payload["construct"], "include_file");
    assert_eq!(w.payload["context"], "pin");
}

#[test]
fn an_include_is_a_name_in_parentheses() {
    for (stmt, why) in [
        (
            "include_file : b.lib;",
            "expected one file name in parentheses",
        ),
        (
            "include_file (a.lib, b.lib);",
            "expected exactly one argument",
        ),
    ] {
        let d = read_with(&format!("library (l) {{ {stmt} }}"), &mut Files::default()).unwrap_err();
        let e = d.iter().find(|d| d.code() == liberty::LIB0007).unwrap();
        assert!(e.message.contains(why), "{}", e.message);
    }
}

#[test]
fn an_included_file_cannot_cross_a_group_boundary() {
    let main = "library (l) { cell (a) { include_file (x.lib); } }";
    for (inc, why) in [
        ("} cell (b) { ", "unmatched"),
        ("pin (p) {", "unclosed group"),
    ] {
        let d = read_with(main, &mut Files::new(&[("x.lib", inc)])).unwrap_err();
        let e = d.iter().find(|d| d.code() == liberty::LIB0001).unwrap();
        assert!(e.message.contains(why), "{}", e.message);
        assert_eq!(files_of(e)[0].0, "x.lib");
    }
}

#[test]
fn include_file_is_supported_in_library_and_cell() {
    use sc_format::coverage::Support;
    for ctx in ["library", "cell"] {
        let c = liberty::constructs::find(ctx, "include_file").unwrap();
        assert_eq!(c.support, Support::Supported, "{ctx}");
    }
}

/// A folder of this test process that is removed at the end of the test.
struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("sc-liberty-inc-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn folder_includes_opens_only_regular_files_next_to_the_including_file() {
    let dir = Dir::new("folder");
    let main = dir.0.join("main.lib");
    std::fs::write(&main, "library (l) { include_file (b.lib); }").unwrap();
    std::fs::write(dir.0.join("b.lib"), CELL_B).unwrap();
    std::fs::create_dir_all(dir.0.join("sub")).unwrap();
    std::fs::create_dir_all(dir.0.join("d.lib")).unwrap();
    let mut inc = liberty::FolderIncludes::new(&[main.as_path()]);
    for name in ["sub/b.lib", "../b.lib", "./b.lib", "/etc/hostname"] {
        let e = inc.open(&main, name).unwrap_err();
        assert!(
            e.contains("only a file name is allowed, no path"),
            "{name}: {e}"
        );
    }
    let (path, text) = inc.open(&main, "b.lib").unwrap();
    assert_eq!(path, dir.0.join("b.lib"));
    assert_eq!(&*text, CELL_B);
    // The same file again is one input.
    assert_eq!(inc.open(&main, "b.lib").unwrap().0, path);
    assert_eq!(
        inc.opened(),
        [liberty::OpenedFile {
            path: path.display().to_string(),
            bytes: CELL_B.as_bytes().to_vec(),
        }]
    );
    assert!(
        inc.open(&main, "gone.lib")
            .unwrap_err()
            .contains("No such file")
    );
    assert_eq!(
        inc.open(&main, "d.lib").unwrap_err(),
        "the file is not a regular file"
    );
    // The Liberty file the resolver was given is not an extra input.
    assert_eq!(inc.open(&main, "main.lib").unwrap().0, main);
    assert_eq!(inc.opened().len(), 1);
}

#[cfg(unix)]
#[test]
fn folder_includes_refuses_a_link_out_of_its_folders() {
    let dir = Dir::new("link");
    let outside = Dir::new("link-out");
    let main = dir.0.join("main.lib");
    std::fs::write(&main, "library (l) { }").unwrap();
    std::fs::write(outside.0.join("o.lib"), CELL_B).unwrap();
    std::os::unix::fs::symlink(outside.0.join("o.lib"), dir.0.join("linked.lib")).unwrap();
    let mut inc = liberty::FolderIncludes::new(&[main.as_path()]);
    assert_eq!(
        inc.open(&main, "linked.lib").unwrap_err(),
        "the file is outside the folders of the Liberty files"
    );
    assert_eq!(inc.opened(), []);
}

#[test]
fn a_library_with_includes_reads_through_folder_includes() {
    let dir = Dir::new("read");
    let main = dir.0.join("main.lib");
    let text = "library (l) { delay_model : table_lookup; include_file (b.lib); }";
    std::fs::write(&main, text).unwrap();
    std::fs::write(dir.0.join("b.lib"), CELL_B).unwrap();
    let mut inc = liberty::FolderIncludes::new(&[main.as_path()]);
    let (lib, d) =
        liberty::read_with(text.as_bytes(), &main.display().to_string(), &mut inc).unwrap();
    assert!(d.is_empty(), "{d:?}");
    assert_eq!(lib.cells[0].name, "b");
}
