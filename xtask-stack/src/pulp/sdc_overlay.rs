//! The constraint lines the corpus appends to the constraint file of a variant
//! (`bench/corpus/pulp-sdc.toml`).
//!
//! The package file stays as it is. [`package_sdc`] reads it and appends the overlay of the
//! variant, so every consumer of the rendered file (synthesis, placement, ORFS, the judge) sees
//! the same constraints. The lines are taken verbatim; the renderer converts units and scales
//! clock periods in them as in the package file.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::kit::Kit;

/// The overlays, read at build time.
const SDC_TOML: &str = include_str!("../../../bench/corpus/pulp-sdc.toml");

/// The file of the overlays.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SdcFile {
    #[serde(default)]
    overlay: Vec<Overlay>,
}

/// The lines appended to one variant.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Overlay {
    /// `design.variant`.
    pub variant: String,
    /// The kits the lines are for (`sky130`, `asap7`): the pin names of the cells differ.
    pub kits: Vec<String>,
    /// Why.
    pub reason: String,
    /// The constraint lines.
    pub sdc: String,
}

/// The overlays of the repository.
///
/// # Errors
/// The file does not parse, names a variant twice, or has an empty entry.
pub(crate) fn overlays() -> Result<Vec<Overlay>> {
    parse(SDC_TOML)
}

fn parse(text: &str) -> Result<Vec<Overlay>> {
    let f: SdcFile = toml::from_str(text).context("bad bench/corpus/pulp-sdc.toml")?;
    for (i, o) in f.overlay.iter().enumerate() {
        if o.sdc.trim().is_empty() || o.reason.trim().is_empty() {
            bail!(
                "pulp-sdc.toml: {}: the lines and the reason are not empty",
                o.variant
            );
        }
        if o.kits.is_empty() {
            bail!("pulp-sdc.toml: {} names no kit", o.variant);
        }
        if let Some(k) = o.kits.iter().find(|k| {
            ![Kit::Sky130, Kit::Asap7]
                .iter()
                .any(|x| x.id() == k.as_str())
        }) {
            bail!("pulp-sdc.toml: {}: {k} is not a kit", o.variant);
        }
        if f.overlay[..i]
            .iter()
            .any(|p| p.variant == o.variant && p.kits.iter().any(|k| o.kits.contains(k)))
        {
            bail!("pulp-sdc.toml: {} has two entries for a kit", o.variant);
        }
    }
    Ok(f.overlay)
}

/// Checks that every overlay names a variant of the manifest (`ids`).
///
/// # Errors
/// An overlay names a variant that is not there.
pub(crate) fn check_variants(overlays: &[Overlay], ids: &[&str]) -> Result<()> {
    for o in overlays {
        if !ids.contains(&o.variant.as_str()) {
            bail!(
                "pulp-sdc.toml: {} is not a variant of the corpus",
                o.variant
            );
        }
    }
    Ok(())
}

/// `text` with the overlay of `id` for `kit` in `overlays` appended; `text` itself when there is
/// none.
pub(crate) fn append(text: &str, id: &str, kit: Kit, overlays: &[Overlay]) -> String {
    let Some(o) = overlays
        .iter()
        .find(|o| o.variant == id && o.kits.iter().any(|k| k == kit.technology()))
    else {
        return text.to_owned();
    };
    let mut out = text.to_owned();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("\n# overlay of the corpus (bench/corpus/pulp-sdc.toml): ");
    out.push_str(&o.reason.split_whitespace().collect::<Vec<_>>().join(" "));
    out.push('\n');
    out.push_str(o.sdc.trim_start_matches('\n'));
    out
}

/// The constraint file `file` of the package for the variant `id` on `kit`, with its overlay.
///
/// # Errors
/// The file cannot be read, or the overlays do not parse.
pub(crate) fn package_sdc(file: &Path, id: &str, kit: Kit) -> Result<String> {
    let text =
        std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    Ok(append(&text, id, kit, &overlays()?))
}

/// The variant whose flow runs the wrapper top below.
pub(crate) const NOPROBE_VARIANT: &str = "cva6.default";
/// The wrapper of `bench/corpus/cva6-tc_sram_stubs.sv`: `cva6` with `rvfi_probes_o` (verification
/// probes) and `cvxif_req_o` (the coprocessor interface, off in the default configuration) left
/// open and `cvxif_resp_i` tied to 0.
pub(crate) const NOPROBE_TOP: &str = "cva6_noprobe";

/// The constraint text without the lines that name the ports the wrapper does not have
/// (`cvxif_resp_i`, `rvfi_probes_o`).
pub(crate) fn without_probe_ports(text: &str) -> String {
    text.lines()
        .filter(|l| l.trim() != "cvxif_resp_i" && !l.contains("rvfi_probes_o"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// Whether the variant `id` has an overlay for `kit`.
///
/// # Errors
/// The overlays do not parse.
pub(crate) fn has(id: &str, kit: Kit) -> Result<bool> {
    Ok(overlays()?
        .iter()
        .any(|o| o.variant == id && o.kits.iter().any(|k| k == kit.technology())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulp::timing::{Reference, SdcUnits, kit_sdc};

    /// The shape of the package file of `serial_link.default`.
    const PKG: &str = "set clk_name clk\nset clk_period 500\n\
        create_clock -name $clk_name -period $clk_period [get_ports clk_i]\n\
        create_clock -name clk_sl -period $clk_period [get_ports clk_sl_i]\n\
        create_clock -name clk_reg -period $clk_period [get_ports clk_reg_i]\n\
        create_clock -name slink_rcv_clk -period 8000 [get_ports slink_rcv_clk_i]\n\
        set_driving_cell -lib_cell INVx1_ASAP7_75t_R -pin Y [get_ports clk_i]\n\
        set_load 1.0 [all_outputs]\n";

    const ID: &str = "serial_link.default";

    #[test]
    fn the_rendered_file_of_serial_link_has_the_overlay_of_its_kit_after_the_package_lines() {
        let all = overlays().unwrap();
        let text = append(PKG, ID, Kit::Sky130, &all);
        assert!(text.starts_with(PKG), "{text}");
        assert!(text.contains("-divide_by 8"), "{text}");
        assert!(
            text.contains(
                "[get_pins -of_objects [get_nets -hierarchical *clk_slow] -filter \"name == Q\"]"
            ),
            "{text}"
        );
        // asap7 has no entry: QN is the net in our netlist and its inverse in the reference one.
        assert_eq!(append(PKG, ID, Kit::Asap7, &all), PKG);
    }

    #[test]
    fn other_variants_and_kits_are_unchanged_byte_for_byte() {
        let all = overlays().unwrap();
        for id in ["serial_link.other", "cva6.default", "ibex.default"] {
            assert_eq!(append(PKG, id, Kit::Sky130, &all), PKG);
        }
        assert!(has(ID, Kit::Sky130).unwrap() && !has(ID, Kit::Asap7).unwrap());
        assert!(!has("ibex.default", Kit::Sky130).unwrap());
    }

    #[test]
    fn the_rendered_overlay_reads_without_an_error_with_the_units_and_the_reference_of_a_kit() {
        let all = overlays().unwrap();
        let reference = Reference {
            driving_cell: "sky130_fd_sc_hd__inv_1".into(),
            driving_pin: "Y".into(),
            input_pin: "A".into(),
            fanout: 4,
            load: 0.0071,
        };
        let cases = [
            (
                Kit::Sky130,
                SdcUnits {
                    time_ns: 1.0,
                    cap_pf: 1.0,
                    reference: Some(&reference),
                },
            ),
            (
                Kit::Sky130,
                SdcUnits {
                    time_ns: 1.0,
                    cap_pf: 1.0,
                    reference: None,
                },
            ),
        ];
        for (kit, units) in cases {
            let text = append(PKG, ID, kit, &all);
            let rendered = kit_sdc(&text, &units, Some(6000)).unwrap();
            assert!(
                rendered.contains("create_generated_clock -name clk_slow"),
                "{rendered}"
            );
            assert!(
                rendered.contains("-group [get_clocks clk_slow]"),
                "{rendered}"
            );
            let (cs, diags) = sc_io::sdc::read(rendered.as_bytes(), "t.sdc").unwrap();
            assert!(
                diags
                    .iter()
                    .all(|d| d.severity() != sc_api::diag::Severity::Error),
                "{kit:?}: {diags:?}"
            );
            assert!(cs.len() >= 5, "{cs:?}");
        }
    }

    #[test]
    fn an_overlay_of_an_unknown_variant_is_refused() {
        let o = parse(
            "[[overlay]]\nvariant = \"nope.default\"\nkits = [\"sky130\"]\nreason = \"r\"\nsdc = \"set_load 1 x\\n\"\n",
        )
        .unwrap();
        let e = check_variants(&o, &["serial_link.default", "ibex.default"])
            .unwrap_err()
            .to_string();
        assert!(e.contains("nope.default is not a variant"), "{e}");
        assert!(check_variants(&overlays().unwrap(), &["serial_link.default"]).is_ok());
    }

    #[test]
    fn every_overlay_variant_is_in_the_committed_manifest() {
        let path = crate::xtask_dir()
            .join("..")
            .join(crate::pulp::manifest::MANIFEST);
        let m = crate::pulp::manifest::Manifest::parse(&std::fs::read_to_string(path).unwrap())
            .unwrap();
        let ids: Vec<&str> = m.variant.iter().map(|v| v.id.as_str()).collect();
        check_variants(&overlays().unwrap(), &ids).unwrap();
    }

    #[test]
    fn a_doubled_empty_or_kitless_entry_is_refused() {
        let one =
            "[[overlay]]\nvariant = \"a.b\"\nkits = [\"sky130\"]\nreason = \"r\"\nsdc = \"x\\n\"\n";
        let e = parse(&format!("{one}{one}")).unwrap_err().to_string();
        assert!(e.contains("a.b has two entries for a kit"), "{e}");
        let asap7 = one.replace("sky130", "asap7");
        assert_eq!(parse(&format!("{one}{asap7}")).unwrap().len(), 2);
        let e = parse(&one.replace("\"x\\n\"", "\"\""))
            .unwrap_err()
            .to_string();
        assert!(e.contains("not empty"), "{e}");
        let e = parse(&one.replace("[\"sky130\"]", "[]"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("names no kit"), "{e}");
        let e = parse(&one.replace("sky130", "gf180"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("gf180 is not a kit"), "{e}");
    }
}
