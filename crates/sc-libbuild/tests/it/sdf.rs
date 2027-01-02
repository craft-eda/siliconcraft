//! The SDF attributes of Liberty on the compiled library, on the kits (needs `SC_SKY130_HD` and
//! `SC_ASAP7`). The counts are those of the Liberty files: every `sdf_cond`, `sdf_cond_start`,
//! `sdf_cond_end` and `sdf_edges` statement of a timing group ends up on exactly one compiled
//! arc (these kits give one related pin to each group that has them), and every `sdf_cond` of a
//! `min_pulse_width` or `minimum_period` group on one compiled group.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_db::library::Library;

use super::asap7::seq;
use super::sky130::built;

/// The number of statements `name : ...;` in the text of a Liberty file.
fn statements(text: &str, name: &str) -> usize {
    text.lines()
        .filter(|l| {
            l.trim_start()
                .strip_prefix(name)
                .is_some_and(|r| r.trim_start().starts_with(':'))
        })
        .count()
}

/// The compiled numbers: `sdf_cond`, `sdf_cond_start`, `sdf_cond_end`, `sdf_edges` of the arcs,
/// and `sdf_cond` of the pulse and period groups.
fn compiled(lib: &Library) -> [usize; 5] {
    let mut n = [0; 5];
    for m in &lib.masters {
        for s in m.arcs.iter().filter_map(|a| a.sdf.as_ref()) {
            n[0] += usize::from(s.cond.is_some());
            n[1] += usize::from(s.cond_start.is_some());
            n[2] += usize::from(s.cond_end.is_some());
            n[3] += usize::from(s.edges.is_some());
        }
        for p in &m.pins {
            n[4] += p
                .pulse
                .min_pulse_width
                .iter()
                .filter(|g| g.sdf_cond.is_some())
                .count();
            n[4] += p
                .pulse
                .minimum_period
                .iter()
                .filter(|g| g.sdf_cond.is_some())
                .count();
        }
    }
    n
}

fn in_files(dir: &std::path::Path, names: &[&str]) -> [usize; 5] {
    let mut n = [0; 5];
    for name in names {
        let text = std::fs::read_to_string(dir.join(name)).unwrap();
        let cond = statements(&text, "sdf_cond");
        let pulse = ["min_pulse_width", "minimum_period"]
            .iter()
            .map(|g| text.matches(&format!("{g} (")).count())
            .sum::<usize>();
        // No kit file gives a pulse or period group with a condition; the counts below would
        // otherwise need the group each statement is in.
        assert_eq!(pulse, 0, "{name}");
        n[0] += cond;
        n[1] += statements(&text, "sdf_cond_start");
        n[2] += statements(&text, "sdf_cond_end");
        n[3] += statements(&text, "sdf_edges");
    }
    n
}

#[test]
fn asap7_arcs_have_the_sdf_conditions_of_the_file() {
    let want = in_files(
        &craft_testdata::asap7(),
        &[
            "asap7sc7p5t_INVBUF_RVT_TT_nldm_220122.lib",
            "asap7sc7p5t_SIMPLE_RVT_TT_nldm_211120.lib",
            "asap7sc7p5t_AO_RVT_TT_nldm_211120.lib",
            "asap7sc7p5t_OA_RVT_TT_nldm_211120.lib",
            "asap7sc7p5t_SEQ_RVT_TT_nldm_220123.lib",
        ],
    );
    // 72 + 2315 + 2109 + 252 `sdf_cond` statements, and no other SDF attribute.
    assert_eq!(want, [4748, 0, 0, 0, 0]);
    assert_eq!(compiled(&seq().library), want);
}

#[test]
fn sky130_has_no_sdf_attributes_and_the_library_has_none() {
    let want = in_files(
        &craft_testdata::sky130_hd(),
        &["sky130_fd_sc_hd__tt_025C_1v80.lib"],
    );
    assert_eq!(want, [0; 5]);
    assert_eq!(compiled(&built().library), want);
    assert!(
        built()
            .library
            .masters
            .iter()
            .flat_map(|m| &m.arcs)
            .all(|a| a.sdf.is_none())
    );
}
