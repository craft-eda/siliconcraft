//! A small rtl-bench package for the tests, written to a temporary folder, so that the tests of
//! the flow run in the default shell without `SC_RTL_BENCH`.
//!
//! The package has four variants: `serial_link.default` and `ibex.minimal` (a constraint file
//! written for the ASAP7 kit, a sky130 period and a cell estimate), `opentitan.earlgrey` (constraint
//! files that are read as they are) and `caliptra.core` (no constraint file and no period). The
//! manifest of the corpus under the root is generated from it the way `bench corpus manifest`
//! generates it, with the periods of the fixture and no rows of the overlay.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use super::rtl_bench::{Overlay, Periods, generate_with};

/// The constraint file of `serial_link.default`: the clock `slink_rcv_clk` has a period of its
/// own, 16 times that of the main clock.
const SERIAL_LINK_SDC: &str = "set clk_name clk\nset clk_port_name clk_i\nset clk_period 500\n\n\
    create_clock -name $clk_name -period $clk_period [get_ports $clk_port_name]\n\
    create_clock -name clk_sl -period $clk_period [get_ports clk_sl_i]\n\
    create_clock -name slink_rcv_clk -period 8000 [get_ports slink_rcv_clk_i]\n\
    set_driving_cell -lib_cell INVx1_ASAP7_75t_R -pin Y [all_inputs]\n\
    set_load 1.0 [all_outputs]\n";

/// The constraint file of `ibex.minimal`.
const IBEX_SDC: &str =
    "set clk_period 1000\ncreate_clock -name clk -period $clk_period [get_ports clk_i]\n";

/// The constraint file of `opentitan.earlgrey`, read as it is.
const EARLGREY_SDC: &str = "create_clock -name main -period 10 [get_ports clk_i]\n";

/// The periods of the fixture.
const PERIODS: &str = "\
[[period]]
variant = \"serial_link.default\"
period_ps = { sky130 = 8000 }
source = \"fixture\"
cells = 10000
pnr = true

[[period]]
variant = \"ibex.minimal\"
period_ps = { sky130 = 13000 }
source = \"fixture\"
cells = 20000
pnr = true

[[period]]
variant = \"opentitan.earlgrey\"
period_ps = { sky130 = 10000, asap7 = 10000 }
source = \"fixture\"
cells = 1160000
pnr = true
";

/// One variant of the package manifest.
fn variant(design: &str, id: &str, top: &str, sdc: &[&str], asap7_ps: Option<u32>) -> String {
    let files: Vec<String> = sdc.iter().map(|f| format!("\"{f}\"")).collect();
    let mut s = format!(
        "[[variant]]\nid = \"{id}\"\ndesign = \"{design}\"\nname = \"{design}\"\n\
         variant = \"{}\"\ndescription = \"d\"\nlicence = \"MIT\"\ntop = \"{top}\"\n\
         language = \"sv-2017\"\nsynthesis_files = \"designs/{design}/variants/v/synth.f\"\n\
         single_unit = false\nslang_flags = [\"--compat=vcs\", \"--allow-use-before-declare\"]\nfrontend_flags = []\nconstraints = [{}]\n\
         sim = {{ simulator = \"verilator\" }}\nworkloads = []\n\
         upstream = \"https://example.org/{design}\"\nupstream_commit = \"abc\"\n\n\
         [variant.defines]\nSYNTHESIS = \"1\"\n\n",
        id.split_once('.').map_or("v", |p| p.1),
        files.join(", ")
    );
    if !sdc.is_empty() {
        let _ = write!(s, "[[variant.clocks]]\nname = \"clk\"\nport = \"clk_i\"\n");
        if let Some(ps) = asap7_ps {
            let _ = write!(s, "[variant.clocks.period_ps]\nasap7 = {ps}.0\n");
        }
        s.push('\n');
    }
    s
}

/// Writes the package to `root/pkg` and the manifest of the corpus to
/// `root/bench/corpus/rtl-bench.toml`; gives the folder of the package.
///
/// # Panics
/// A file cannot be written.
pub(crate) fn write(root: &Path) -> PathBuf {
    let pkg = root.join("pkg");
    let mut manifest = String::new();
    manifest += &variant(
        "serial_link",
        "serial_link.default",
        "t",
        &["designs/serial_link/constraints/default.asap7.sdc"],
        Some(500),
    );
    manifest += &variant(
        "ibex",
        "ibex.minimal",
        "ibex_minimal_synth",
        &["designs/ibex/constraints/minimal.asap7.sdc"],
        Some(1000),
    );
    manifest += &variant(
        "opentitan",
        "opentitan.earlgrey",
        "chip_earlgrey_asic",
        &["designs/opentitan/constraints/chip.sdc"],
        None,
    );
    manifest += &variant("caliptra", "caliptra.core", "caliptra_top", &[], None);
    let files: [(&str, &str); 4 + 4] = [
        ("MANIFEST.toml", &manifest),
        (
            "designs/serial_link/constraints/default.asap7.sdc",
            SERIAL_LINK_SDC,
        ),
        ("designs/ibex/constraints/minimal.asap7.sdc", IBEX_SDC),
        ("designs/opentitan/constraints/chip.sdc", EARLGREY_SDC),
        ("designs/serial_link/src/a.sv", "module t; endmodule\n"),
        (
            "designs/ibex/src/a.sv",
            "module ibex_minimal_synth; endmodule\n",
        ),
        (
            "designs/opentitan/src/a.sv",
            "module chip_earlgrey_asic; endmodule\n",
        ),
        (
            "designs/caliptra/src/a.sv",
            "module caliptra_top; endmodule\n",
        ),
    ];
    for (rel, text) in files {
        let p = pkg.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    for design in ["serial_link", "ibex", "opentitan", "caliptra"] {
        let list = pkg.join(format!("designs/{design}/variants/v/synth.f"));
        std::fs::create_dir_all(list.parent().unwrap()).unwrap();
        std::fs::write(list, "src/a.sv\n").unwrap();
    }
    let m = generate_with(
        &pkg,
        &Periods::parse(PERIODS).unwrap(),
        &Overlay::parse("").unwrap(),
    )
    .unwrap();
    let corpus = root.join("bench/corpus");
    std::fs::create_dir_all(&corpus).unwrap();
    std::fs::write(corpus.join("rtl-bench.toml"), m.text().unwrap()).unwrap();
    pkg
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulp::kit::Kit;

    #[test]
    fn the_fixture_is_a_manifest_the_flow_reads() {
        let t = tempfile::tempdir().unwrap();
        let pkg = write(t.path());
        let v = super::super::rtl_bench::variant_of(t.path(), "serial_link.default").unwrap();
        assert_eq!(v.period_of(Kit::ASAP7), Some(500));
        assert_eq!(v.period_of(Kit::SKY130), Some(8000));
        assert!(v.kit_sdc(&pkg).is_some());
        let e = super::super::rtl_bench::variant_of(t.path(), "opentitan.earlgrey").unwrap();
        assert!(!e.sdc.is_empty() && e.kit_sdc(&pkg).is_none());
        assert_eq!(e.cells, 1_160_000);
        let c = super::super::rtl_bench::variant_of(t.path(), "caliptra.core").unwrap();
        assert!(c.sdc.is_empty() && c.period_of(Kit::SKY130).is_none());
    }
}
