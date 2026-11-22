//! The I/O libraries of sky130 (`sky130_ef_io`) and IHP sg13g2 build and give their cells a role.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use sc_api::diag::{Diagnostic, Severity};
use sc_db::library::{Domain, IoRole, Polarity, Role};
use sc_libbuild::{Built, FitKnobs, SourceFile, build_multi};

fn file(path: &Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.file_name().unwrap().to_string_lossy().into_owned(),
    }
}

fn sorted(dir: &Path, prefix: &str, ext: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            let n = p.file_name().unwrap().to_string_lossy();
            n.starts_with(prefix) && n.ends_with(ext)
        })
        .collect();
    v.sort();
    v
}

fn build(liberty: &[PathBuf], tech: &Path, lefs: &[PathBuf]) -> Built {
    let inputs = sc_libbuild::LibInputs {
        liberty: file(&liberty[0]),
        tech_lef: file(tech),
        cell_lefs: lefs.iter().map(|p| file(p)).collect(),
    };
    let more: Vec<SourceFile> = liberty[1..].iter().map(|p| file(p)).collect();
    build_multi(&inputs, &more, &FitKnobs::default(), "test").unwrap_or_else(|d| {
        for d in &d {
            println!("{:?} {} {}", d.severity(), d.code().as_str(), d.message);
        }
        panic!("the build failed");
    })
}

/// The `sky130_ef_io` library: every LEF file and every TT Liberty file, with the technology LEF
/// of the high-density kit.
fn sky130() -> &'static Built {
    static B: OnceLock<Built> = OnceLock::new();
    B.get_or_init(|| {
        let io = sc_testdata::sky130_io();
        let hd = sc_testdata::sky130_hd();
        build(
            &sorted(&io, "sky130_ef_io__", ".lib"),
            &hd.join("sky130_fd_sc_hd__nom.tlef"),
            &sorted(&io, "sky130_ef_io__", ".lef"),
        )
    })
}

/// The IHP I/O library of one corner file, with the I/O LEF, the bond pad LEF and the
/// technology LEF.
fn ihp(corner: &str) -> Built {
    let io = sc_testdata::ihp_io();
    build(
        &[io.join(format!("sg13g2_io_{corner}.lib"))],
        &io.join("sg13g2_tech.lef"),
        &[io.join("sg13g2_io.lef"), io.join("bondpad_70x70.lef")],
    )
}

type Summary = Vec<(String, Severity, u64)>;

/// The codes with their severity and count of occurrences, sorted by code and severity.
fn summary(diags: &[Diagnostic]) -> Summary {
    let mut out: Vec<(String, Severity, u64)> = Vec::new();
    for d in diags {
        let n = d
            .payload
            .get("count")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(1);
        let c = d.code().as_str();
        if let Some(e) = out.iter_mut().find(|e| e.0 == c && e.1 == d.severity()) {
            e.2 += n;
        } else {
            out.push((c.to_owned(), d.severity(), n));
        }
    }
    out.sort_by(|a, b| (&a.0, a.1 as u8).cmp(&(&b.0, b.1 as u8)));
    out
}

const IHP_CORNERS: [&str; 6] = [
    "typ_1p2V_3p3V_25C",
    "typ_1p5V_3p3V_25C",
    "fast_1p32V_3p6V_m40C",
    "fast_1p65V_3p6V_m40C",
    "slow_1p08V_3p0V_125C",
    "slow_1p35V_3p0V_125C",
];

fn cell<'a>(b: &'a Built, name: &str) -> (&'a sc_db::library::Master, sc_db::library::IoCell) {
    let c = b
        .library
        .io_cells()
        .into_iter()
        .find(|c| b.library.masters[c.master].name == name)
        .unwrap_or_else(|| panic!("{name} is not an I/O cell"));
    (&b.library.masters[c.master], c)
}

fn pad_of<'a>(m: &'a sc_db::library::Master, pin: &str) -> &'a sc_db::library::PinPad {
    m.pins
        .iter()
        .find(|p| p.name == pin)
        .unwrap()
        .pad
        .as_ref()
        .unwrap_or_else(|| panic!("{pin} has no pad data"))
}

fn expect(rows: &[(&str, Severity, u64)]) -> Vec<(String, Severity, u64)> {
    rows.iter().map(|&(c, s, n)| (c.to_owned(), s, n)).collect()
}

#[test]
fn sky130_ef_io_builds_with_only_the_listed_diagnostics() {
    use Severity::{Note, Warning};
    let b = sky130();
    assert_eq!(
        summary(&b.diags),
        expect(&[
            ("LB0009", Warning, 96),
            ("LB0010", Warning, 24),
            ("LB0012", Note, 28),
            ("LB0019", Warning, 10),
            ("LB0020", Note, 175),
            ("LB0021", Warning, 74),
            ("LB0028", Note, 10),
            ("LB0031", Warning, 1),
            ("LB0033", Note, 4),
            ("LB0034", Warning, 4),
            ("LB0035", Note, 32),
            ("LB0043", Note, 1),
            ("LB0079", Note, 2),
            ("LB0088", Note, 189),
            ("LB0089", Note, 2),
            ("LB0129", Note, 50),
            ("LB0144", Note, 8),
            ("LEF0003", Note, 55),
            ("LEF0011", Note, 5),
            ("LIB0005", Note, 200),
            ("LIB0006", Warning, 50),
        ])
    );
}

#[test]
fn sky130_roles_come_from_markers_that_decide_alone() {
    let b = sky130();
    let io = b.library.io_cells();
    let count = |f: &dyn Fn(&Role) -> bool| io.iter().filter(|c| f(&c.role)).count();
    // 3 `PAD`, 2 `PAD INOUT`, 23 `PAD POWER`, 8 `PAD SPACER`, one `ENDCAP TOPRIGHT`.
    assert_eq!(io.len(), 37);
    assert_eq!(count(&|r| *r == Role::Decided(IoRole::Corner)), 1);
    assert_eq!(count(&|r| *r == Role::Decided(IoRole::SignalPad)), 2);
    assert_eq!(count(&|r| *r == Role::Decided(IoRole::SupplyPad)), 23);
    assert_eq!(
        count(&|r| *r == Role::Ambiguous(vec![IoRole::Corner, IoRole::Filler, IoRole::Break])),
        8
    );
    // The three analog pads: no pad pin is marked, so any cell of the ring.
    assert_eq!(
        count(&|r| *r
            == Role::Ambiguous(vec![
                IoRole::SignalPad,
                IoRole::SupplyPad,
                IoRole::Corner,
                IoRole::Filler,
                IoRole::Break,
            ])),
        3
    );
    let (m, c) = cell(b, "sky130_ef_io__corner_pad");
    assert_eq!(c.role, Role::Decided(IoRole::Corner));
    assert_eq!(
        m.io.as_ref().unwrap().sub.unwrap().lef_words(),
        "ENDCAP TOPRIGHT"
    );
    assert_eq!((m.size.x, m.size.y), (200_000, 204_000));
    let (_, c) = cell(b, "sky130_ef_io__gpiov2_pad");
    assert_eq!(c.role, Role::Decided(IoRole::SignalPad));
    let (m, c) = cell(b, "sky130_ef_io__com_bus_slice_1um");
    assert_eq!(
        c.role,
        Role::Ambiguous(vec![IoRole::Corner, IoRole::Filler, IoRole::Break])
    );
    assert_eq!(m.size.x, 1000);
    assert!(m.site.is_none(), "sky130 pads name no site");
    let (_, c) = cell(b, "sky130_ef_io__analog_pad");
    assert_eq!(
        c.role,
        Role::Ambiguous(vec![
            IoRole::SignalPad,
            IoRole::SupplyPad,
            IoRole::Corner,
            IoRole::Filler,
            IoRole::Break,
        ])
    );
    assert!(
        {
            let bare = b
                .library
                .masters
                .iter()
                .position(|m| m.name == "sky130_ef_io__bare_pad")
                .expect("bare_pad is in the library");
            b.library.io_cells().iter().all(|c| c.master != bare)
        },
        "a BLOCK macro is not an I/O cell"
    );
}

#[test]
fn sky130_supply_pads_keep_the_related_pin_of_their_pad_pin() {
    let b = sky130();
    let (m, c) = cell(b, "sky130_ef_io__vddio_hvc_clamped_pad");
    assert_eq!(c.role, Role::Decided(IoRole::SupplyPad));
    let s: Vec<_> = c
        .supplies
        .iter()
        .map(|s| {
            (
                s.pin.as_str(),
                s.polarity,
                s.rail.as_deref(),
                s.related.as_deref(),
                s.domain,
            )
        })
        .collect();
    assert_eq!(
        s,
        [("VDDIO_PAD", Polarity::Power, None, Some("VDDIO"), None)]
    );
    assert!(pad_of(m, "VDDIO_PAD").is_pad);
    let (_, c) = cell(b, "sky130_ef_io__vssd_lvc_clamped_pad");
    let s: Vec<_> = c
        .supplies
        .iter()
        .map(|s| {
            (
                s.pin.as_str(),
                s.polarity,
                s.rail.as_deref(),
                s.related.as_deref(),
                s.domain,
            )
        })
        .collect();
    assert_eq!(
        s,
        [("VSSD_PAD", Polarity::Ground, None, Some("VSSD"), None)]
    );
    // The related pin is kept as Liberty writes it: this pad pin of a ground pad is related to
    // another rail than its own, so it decides no rail.
    let (_, c) = cell(b, "sky130_ef_io__vssio_hvc_clamped_pad");
    assert_eq!(c.supplies[0].related.as_deref(), Some("VSSD"));
    // No Liberty file for this one: the pad pin is not marked and the pins are the candidates.
    let (_, c) = cell(b, "sky130_ef_io__vccd_lvc_pad");
    assert_eq!(c.role, Role::Decided(IoRole::SupplyPad));
    assert_eq!(c.supplies.len(), 0);
    assert!(
        c.supply_candidates
            .iter()
            .any(|p| p == "VCCD_PAD" || p == "VCCD")
    );
}

#[test]
fn sky130_pad_pin_levels_are_resolved_in_volts() {
    let b = sky130();
    let (m, _) = cell(b, "sky130_ef_io__gpiov2_pad");
    let io = m.io.as_ref().unwrap();
    assert!(io.pad_cell && io.dont_touch && !io.is_filler_cell);
    let pad = pad_of(m, "PAD");
    assert!(pad.is_pad);
    let pad_pin = m.pins.iter().find(|p| p.name == "PAD").unwrap();
    let name = |i: Option<u16>| i.map(|i| m.pins[usize::from(i)].name.as_str());
    assert_eq!(name(pad_pin.related.power), Some("VDDIO"));
    assert_eq!(name(pad_pin.related.ground), Some("VSSIO"));
    let core = m
        .pins
        .iter()
        .filter_map(|p| p.pad.as_ref()?.input_voltage.as_ref())
        .find(|l| l.name == "GENERAL_CORE_VOLTAGE")
        .unwrap();
    assert_eq!(
        (core.vil, core.vih, core.vimin, core.vimax),
        (Some(0.54), Some(1.26), Some(-0.09), Some(1.89))
    );
}

#[test]
fn ihp_builds_for_every_corner_with_only_the_listed_diagnostics() {
    use Severity::{Note, Warning};
    let common = |extra: &[(&str, Severity, u64)]| {
        let mut rows = vec![
            ("LB0009", Warning, 44),
            ("LB0012", Note, 1),
            ("LB0019", Warning, 22),
            ("LB0020", Note, 2),
            ("LB0028", Note, 1),
            ("LB0031", Warning, 1),
        ];
        rows.extend_from_slice(extra);
        rows.extend_from_slice(&[
            ("LB0043", Note, 1),
            ("LB0126", Note, 22),
            ("LEF0003", Note, 26),
            ("LEF0011", Note, 26),
            ("LIB0005", Note, 73),
        ]);
        rows.sort_by(|a, b| (a.0, a.1 as u8).cmp(&(b.0, b.1 as u8)));
        expect(&rows)
    };
    let want: [(&str, Summary); 6] = [
        ("typ_1p2V_3p3V_25C", common(&[("LB0036", Note, 2)])),
        (
            "typ_1p5V_3p3V_25C",
            common(&[("LB0033", Note, 12), ("LB0036", Note, 2)]),
        ),
        ("fast_1p32V_3p6V_m40C", common(&[("LB0036", Note, 2)])),
        (
            "fast_1p65V_3p6V_m40C",
            common(&[("LB0033", Note, 12), ("LB0036", Note, 2)]),
        ),
        (
            "slow_1p08V_3p0V_125C",
            common(&[("LB0033", Note, 3), ("LB0036", Note, 2)]),
        ),
        (
            "slow_1p35V_3p0V_125C",
            common(&[("LB0033", Note, 1), ("LB0036", Note, 2)]),
        ),
    ];
    for (corner, rows) in want {
        assert!(IHP_CORNERS.contains(&corner));
        let b = ihp(corner);
        assert_eq!(summary(&b.diags), rows, "{corner}");
        // The resources other than pad slots are named in a note, the bond pad count is read.
        assert!(
            b.diags.iter().any(|d| d.code().as_str() == "LIB0005"
                && d.message.contains("pad_drivers")
                && d.message
                    .contains("cell area resource other than pad slots")),
            "{corner}"
        );
        let msg = |code: &str| {
            b.diags
                .iter()
                .find(|d| d.code().as_str() == code)
                .map_or_else(|| panic!("{corner}: no {code}"), |d| d.message.clone())
        };
        assert!(msg("LB0012").contains("physical-only masters"), "{corner}");
        assert!(msg("LB0028").contains("sg13g2_IOPadAnalog"), "{corner}");
    }
}

#[test]
fn ihp_roles_and_pad_data() {
    let b = ihp("typ_1p2V_3p3V_25C");
    let io = b.library.io_cells();
    // 22 macros of `sg13g2_io.lef` and the bond pad.
    assert_eq!(io.len(), 23);
    let spacer = Role::Ambiguous(vec![IoRole::Corner, IoRole::Filler, IoRole::Break]);
    for n in ["sg13g2_Corner", "sg13g2_Filler200", "sg13g2_Filler10000"] {
        assert_eq!(cell(&b, n).1.role, spacer, "{n}");
    }
    assert_eq!(
        cell(&b, "bondpad_70x70").1.role,
        Role::Ambiguous(vec![IoRole::BondPad])
    );
    for n in [
        "sg13g2_IOPadIn",
        "sg13g2_IOPadOut4mA",
        "sg13g2_IOPadTriOut16mA",
        "sg13g2_IOPadInOut30mA",
        "sg13g2_IOPadAnalog",
    ] {
        assert_eq!(cell(&b, n).1.role, Role::Decided(IoRole::SignalPad), "{n}");
    }
    // `drive_current` is in the `current_unit` of the file.
    for (n, ma) in [
        ("sg13g2_IOPadOut4mA", 4.0),
        ("sg13g2_IOPadOut16mA", 16.0),
        ("sg13g2_IOPadInOut30mA", 30.0),
    ] {
        let (m, _) = cell(&b, n);
        assert_eq!(pad_of(m, "pad").drive_current_ma, Some(ma), "{n}");
    }
    let (m, _) = cell(&b, "sg13g2_IOPadIn");
    let io = m.io.as_ref().unwrap();
    assert_eq!(io.bond_pads, Some(1));
    assert_eq!(
        m.site.map(|s| b.library.sites[s.index()].name.as_str()),
        Some("sg13g2_ioSite")
    );
    assert_eq!((m.size.x, m.size.y), (80_000, 180_000));
    // The I/O supply is told from the core supply by the pad pin of the signal pads.
    let (_, c) = cell(&b, "sg13g2_IOPadIOVdd");
    assert_eq!(c.role, Role::Decided(IoRole::SupplyPad));
    assert_eq!(c.supplies.len(), 1);
    assert_eq!(c.supplies[0].rail.as_deref(), Some("iovdd"));
    assert_eq!(c.supplies[0].domain, Some(Domain::Io));
    assert_eq!(c.supplies[0].volts, Some(3.3));
    let (_, c) = cell(&b, "sg13g2_IOPadVdd");
    assert_eq!(c.supplies[0].rail.as_deref(), Some("vdd"));
    assert_eq!(c.supplies[0].domain, None);
    assert_eq!(c.supplies[0].volts, Some(1.2));
    let (_, c) = cell(&b, "sg13g2_IOPadVss");
    assert_eq!(c.supplies[0].polarity, Polarity::Ground);
}
