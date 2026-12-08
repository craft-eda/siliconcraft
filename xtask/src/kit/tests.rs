use super::*;

// The files of the kit that the tests read are compiled in, so the affected selection and the test
// cache see them as inputs of `xtask`.
const SOURCES_TOML: &str = include_str!("../../../example-kit/sources.toml");
const PINS_TOML: &str = include_str!("../../../example-kit/pins.toml");
const README: &str = include_str!("../../../example-kit/README.md");
const COUNTER_TCL: &str = include_str!("../../../example-kit/counter.tcl");
/// The Nix files that pin the development copies of the sources.
const NIX_FILES: &[(&str, &str)] = &[
    ("nix/sky130.nix", include_str!("../../../nix/sky130.nix")),
    (
        "nix/pulp-bench.nix",
        include_str!("../../../nix/pulp-bench.nix"),
    ),
];

fn real_sources() -> Sources {
    toml::from_str(SOURCES_TOML).unwrap()
}

fn real_pins() -> Pins {
    toml::from_str(PINS_TOML).unwrap()
}

fn repo() -> PathBuf {
    // `CARGO_MANIFEST_DIR` is read at run time: a cloned test binary keeps the compiled-in one.
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    PathBuf::from(manifest)
        .parent()
        .expect("xtask is below the root")
        .to_path_buf()
}

#[test]
fn a_flat_copy_keeps_cells_in_their_folder_and_the_rest_at_the_top() {
    let f = Layout::FlatCells;
    assert_eq!(f.local("timing/a.lib"), "a.lib");
    assert_eq!(f.local("tech/b.tlef"), "b.tlef");
    assert_eq!(f.local("cells/a2111o/x_1.lef"), "cells/x_1.lef");
    assert_eq!(Layout::Tree.local("designs/d/s.sv"), "designs/d/s.sv");
}

#[test]
fn the_cell_folder_drops_only_a_numeric_drive() {
    assert_eq!(cell_folder("a2111o_1"), "a2111o");
    assert_eq!(cell_folder("lpflow_bleeder_1"), "lpflow_bleeder");
    assert_eq!(cell_folder("macro_sparecell"), "macro_sparecell");
    assert_eq!(cell_folder("probe_p_8"), "probe_p");
    assert_eq!(cell_folder("conb"), "conb");
}

#[test]
fn every_source_is_the_one_its_nix_file_pins() {
    let s = real_sources();
    assert!(!s.source.is_empty());
    for (name, src) in &s.source {
        let nix = NIX_FILES
            .iter()
            .find(|(f, _)| *f == src.nix_file)
            .map_or_else(
                || panic!("{name}: add {} to NIX_FILES", src.nix_file),
                |(_, text)| *text,
            );
        assert!(
            nix.contains(&src.nix_pin),
            "{name}: {} does not pin {}",
            src.nix_file,
            src.nix_pin
        );
        assert_eq!(
            src.commit.len(),
            40,
            "{name}: the commit is not a full hash"
        );
        assert!(src.commit.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    assert!(s.source.contains_key(&s.design.source));
}

#[test]
fn every_pin_has_a_digest_and_a_plain_unique_kit_path() {
    let root = repo();
    let s = real_sources();
    let pins = real_pins();
    let mut seen = std::collections::BTreeSet::new();
    for p in &pins.file {
        assert_eq!(p.sha256.len(), 64, "{}", p.path);
        assert!(
            p.sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        );
        let k = s.kit_path(p).unwrap();
        plain(&k).unwrap();
        assert!(seen.insert(k.clone()), "{k} twice");
        assert!(
            !root.join(KIT_DIR).join(&k).exists(),
            "{k} is pinned and a file of {KIT_DIR}"
        );
    }
    let g = generated(&s, &pins).unwrap();
    let lefs = &g["sky130hd/cell_lefs.tcl"];
    assert!(lefs.contains("sky130hd/cells/sky130_fd_sc_hd__dfxtp_1.lef"));
    assert!(
        pins.file
            .iter()
            .any(|p| p.list.as_deref() == Some("sources"))
    );
}

#[test]
fn the_readme_of_the_kit_names_every_source_and_commit() {
    let s = real_sources();
    for src in s.source.values() {
        assert!(README.contains(&src.repository), "{}", src.repository);
        assert!(README.contains(&src.commit), "{}", src.commit);
    }
    assert!(README.contains(&s.design.variant));
}

/// A source table with one source of each layout and a design of the second.
fn sources() -> Sources {
    let src = |layout, prefix: &str| Source {
        repository: "o/r".to_owned(),
        commit: "c".repeat(40),
        licence: "Apache-2.0".to_owned(),
        env: "SC_X".to_owned(),
        nix: "x".to_owned(),
        nix_file: "nix/x.nix".to_owned(),
        nix_pin: "c".to_owned(),
        layout,
        kit_prefix: prefix.to_owned(),
        archive: None,
    };
    Sources {
        source: BTreeMap::from([
            ("lib".to_owned(), src(Layout::FlatCells, "sky130hd/")),
            ("rtl".to_owned(), src(Layout::Tree, "")),
        ]),
        design: DesignPin {
            source: "rtl".to_owned(),
            package: Package::RtlBench,
            variant: "core.small".to_owned(),
            folder: "designs/core".to_owned(),
            licence: "MIT".to_owned(),
        },
    }
}

fn pin(source: &str, path: &str, bytes: &[u8], list: Option<&str>) -> Pin {
    Pin {
        source: source.to_owned(),
        path: path.to_owned(),
        sha256: sha256_hex(bytes),
        list: list.map(str::to_owned),
    }
}

/// Writes `files` below `dir`.
fn write_all(dir: &Path, files: &[(&str, &[u8])]) {
    for (p, b) in files {
        let f = dir.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, b).unwrap();
    }
}

/// A repository root, a copy of each source and the pins of their files, below `t`.
fn kit_inputs(t: &Path) -> (PathBuf, Pins, BTreeMap<String, (PathBuf, Layout)>) {
    let root = t.join("root");
    write_all(
        &root,
        &[
            ("LICENSE", b"licence text"),
            ("example-kit/README.md", b"readme"),
            ("example-kit/sources.toml", b"not copied"),
            ("example-kit/pins.toml", b"not copied"),
            ("example-kit/flow.tcl", b"source library.tcl"),
        ],
    );
    let lib = t.join("lib");
    write_all(
        &lib,
        &[
            ("a.lib", b"liberty"),
            ("cells/sky130_fd_sc_hd__inv_1.lef", b"lef"),
        ],
    );
    let rtl = t.join("rtl");
    write_all(
        &rtl,
        &[
            ("designs/core/src/top.sv", b"module top; endmodule"),
            ("designs/core/inc/defs.svh", b"`define X"),
            ("designs/core/LICENSE", b"MIT"),
        ],
    );
    let pins = Pins {
        include_dirs: vec!["designs/core/inc".to_owned()],
        defines: vec!["SYNTHESIS".to_owned(), "W=8".to_owned()],
        file: vec![
            pin("lib", "timing/a.lib", b"liberty", None),
            pin("lib", "cells/inv/sky130_fd_sc_hd__inv_1.lef", b"lef", None),
            pin(
                "rtl",
                "designs/core/src/top.sv",
                b"module top; endmodule",
                Some("sources"),
            ),
            pin(
                "rtl",
                "designs/core/inc/defs.svh",
                b"`define X",
                Some("headers"),
            ),
            pin("rtl", "designs/core/LICENSE", b"MIT", None),
        ],
    };
    let copies = BTreeMap::from([
        ("lib".to_owned(), (lib, Layout::FlatCells)),
        ("rtl".to_owned(), (rtl, Layout::Tree)),
    ]);
    (root, pins, copies)
}

#[test]
fn the_kit_has_the_pinned_own_and_generated_files() {
    let t = tempfile::tempdir().unwrap();
    let (root, pins, copies) = kit_inputs(t.path());
    let kit = t.path().join("kit");
    assemble(&root, &kit, &sources(), &pins, &copies).unwrap();
    let mut files = walk(&kit).unwrap();
    files.sort();
    assert_eq!(
        files,
        [
            "LICENSES/Apache-2.0.txt",
            "README.md",
            "SOURCES.toml",
            "designs/core/LICENSE",
            "designs/core/files.tcl",
            "designs/core/inc/defs.svh",
            "designs/core/src/top.sv",
            "flow.tcl",
            "sky130hd/a.lib",
            "sky130hd/cell_lefs.tcl",
            "sky130hd/cells/sky130_fd_sc_hd__inv_1.lef",
        ]
    );
    let read = |p: &str| std::fs::read_to_string(kit.join(p)).unwrap();
    assert_eq!(
        read("designs/core/files.tcl"),
        "# The file list of core.small: the sources in order, the headers, the include folders and the\n\
         # macro definitions.\n\
         set sources {\n    designs/core/src/top.sv\n}\n\
         set headers {\n    designs/core/inc/defs.svh\n}\n\
         set include_dirs {\n    designs/core/inc\n}\n\
         set defines {\n    SYNTHESIS\n    W=8\n}\n"
    );
    assert_eq!(
        read("sky130hd/cell_lefs.tcl"),
        "# The cell LEF files of the sky130 HD library, for lib.build.\n\
         set cell_lefs {\n    sky130hd/cells/sky130_fd_sc_hd__inv_1.lef\n}\n"
    );
    let table = read("SOURCES.toml");
    assert!(table.contains(
        "path = \"designs/core/LICENSE\"\nsource = \"o/r\"\ncommit = \"cccccccccccccccccccccccccccccccccccccccc\"\nlicence = \"MIT\"\n"
    ));
    assert!(table.contains(
        "url = \"https://raw.githubusercontent.com/o/r/cccccccccccccccccccccccccccccccccccccccc/timing/a.lib\""
    ));
    assert_eq!(read("LICENSES/Apache-2.0.txt"), "licence text");
}

#[test]
fn a_file_whose_bytes_are_not_the_pinned_ones_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let (root, pins, copies) = kit_inputs(t.path());
    assemble(&root, &t.path().join("kit"), &sources(), &pins, &copies).unwrap();
    let mut bad = pins.clone();
    bad.file[0].sha256 = sha256_hex(b"other");
    let err = assemble(&root, &t.path().join("kit2"), &sources(), &bad, &copies).unwrap_err();
    assert!(format!("{err:#}").contains("pinned"), "{err:#}");
}

#[test]
fn a_path_that_leaves_the_kit_is_refused() {
    for p in ["../x", "/abs", "a/../b", "", "./a"] {
        assert!(plain(p).is_err(), "{p}");
    }
    plain("a/b.sv").unwrap();
}

#[test]
fn the_design_files_follow_the_file_list_then_the_headers_then_the_licences() {
    let t = tempfile::tempdir().unwrap();
    let c = t.path();
    write_all(
        c,
        &[
            (
                "MANIFEST.toml",
                b"[[variant]]\nid = \"core.small\"\ndesign = \"core\"\nsynthesis_files = \"designs/core/variants/small/synth.f\"\ninclude_dirs = [\"designs/core/inc\"]\n[variant.defines]\nSYNTHESIS = \"\"\nW = \"8\"\n",
            ),
            (
                "designs/core/variants/small/synth.f",
                b"# a comment\nsrc/b.sv\nsrc/a.sv\n",
            ),
            ("designs/core/inc/z.svh", b""),
            ("designs/core/inc/a.vh", b""),
            ("designs/core/inc/notes.md", b""),
            (
                "designs/core/design.toml",
                b"[source]\nlicence_files = [\"LICENSE\"]\n[[source.dependency]]\nlicence_files = [\"dep/COPYING\", \"LICENSE\"]\n",
            ),
        ],
    );
    let got = design_files(c, Package::RtlBench, "core.small").unwrap();
    assert_eq!(got.include_dirs, ["designs/core/inc"]);
    assert_eq!(got.defines, ["SYNTHESIS", "W=8"]);
    let want: Vec<(String, Option<&str>)> = vec![
        ("designs/core/src/b.sv".into(), Some("sources")),
        ("designs/core/src/a.sv".into(), Some("sources")),
        ("designs/core/inc/a.vh".into(), Some("headers")),
        ("designs/core/inc/z.svh".into(), Some("headers")),
        ("designs/core/design.toml".into(), None),
        ("designs/core/LICENSE".into(), None),
        ("designs/core/dep/COPYING".into(), None),
    ];
    assert_eq!(got.files, want);
    assert!(design_files(c, Package::RtlBench, "core.big").is_err());
}

#[test]
fn the_pins_text_reads_back_to_the_same_pins() {
    let pins = Pins {
        include_dirs: vec!["a/b".to_owned()],
        defines: vec!["X=1".to_owned()],
        file: vec![
            pin("lib", "timing/a.lib", b"x", None),
            pin("rtl", "designs/c/a.sv", b"y", Some("sources")),
        ],
    };
    let back: Pins = toml::from_str(&pins_text(&pins)).unwrap();
    assert_eq!(back, pins);
}

#[test]
fn the_readme_and_the_counter_script_give_the_first_try_of_the_smoke_test() {
    let line = first_try();
    for (f, text) in [("README.md", README), ("counter.tcl", COUNTER_TCL)] {
        assert!(text.contains(&line), "{f} does not give `{line}`");
    }
}

#[test]
fn a_pulp_file_list_gives_its_sources_folders_defines_and_licences() {
    let t = tempfile::tempdir().unwrap();
    let c = t.path();
    write_all(
        c,
        &[
            (
                "core/variants/small/filelist.f",
                b"+incdir+../../main/rtl\n+define+SYNTHESIS\n../../main/rtl/pkg.sv\ntop.sv\n",
            ),
            ("core/main/rtl/pkg.sv", b""),
            ("core/main/rtl/defs.svh", b""),
            ("core/variants/small/top.sv", b""),
        ],
    );
    let got = design_files(c, Package::PulpBench, "core.small").unwrap();
    assert_eq!(got.include_dirs, ["core/main/rtl"]);
    assert_eq!(got.defines, ["SYNTHESIS"]);
    let want: Vec<(String, Option<&str>)> = vec![
        ("core/main/rtl/pkg.sv".into(), Some("sources")),
        ("core/variants/small/top.sv".into(), Some("sources")),
        ("core/main/rtl/defs.svh".into(), Some("headers")),
        ("LICENSE".into(), None),
        ("LICENSE.Apache-2.0".into(), None),
        ("LICENSE.SHL-0.51".into(), None),
        ("core/main/LICENSE".into(), None),
    ];
    assert_eq!(got.files, want);
    // A path that leaves the package is refused.
    write_all(
        c,
        &[("core/variants/bad/filelist.f", b"../../../../x.sv\n")],
    );
    assert!(design_files(c, Package::PulpBench, "core.bad").is_err());
}
