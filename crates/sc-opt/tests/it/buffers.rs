//! The buffer list against the library: `OPT0001`, `OPT0002`, `OPT0020`.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    clippy::similar_names,
    reason = "test code"
)]

use craft_core::id::LibCellId;
use sc_opt::usable_buffers;
use sc_synth::DontUse;

use crate::common::{cell, libset};

fn names(libs: &craft_db::LibSet, ids: &[LibCellId]) -> Vec<String> {
    ids.iter().map(|&i| libs.master(i).name.clone()).collect()
}

#[test]
fn an_empty_list_takes_every_buffer_by_function() {
    let libs = libset();
    let got = usable_buffers(&libs, &[], &DontUse::none()).unwrap();
    // `BUF1SEQ` is sequential, `BUFTRI` is three-state, `BUFXOR` inverts.
    assert_eq!(names(&libs, &got), ["BUF1", "BUF2"]);
}

#[test]
fn a_list_keeps_its_order_and_drops_repeats() {
    let libs = libset();
    let list: Vec<String> = ["BUF2", "BUF1", "BUF2"].map(String::from).to_vec();
    let got = usable_buffers(&libs, &list, &DontUse::none()).unwrap();
    assert_eq!(names(&libs, &got), ["BUF2", "BUF1"]);
    assert_eq!(got[1], cell(&libs, "BUF1"));
}

#[test]
fn entries_that_are_no_cell_or_no_buffer() {
    let libs = libset();
    let list: Vec<String> = ["BUF1", "NOPE", "INV1"].map(String::from).to_vec();
    let errs = usable_buffers(&libs, &list, &DontUse::none()).unwrap_err();
    assert_eq!(errs.len(), 2);
    assert_eq!(errs[0].code().as_str(), "OPT0002");
    assert!(
        errs[0].message.contains("entry 1 `NOPE`"),
        "{}",
        errs[0].message
    );
    assert_eq!(errs[1].code().as_str(), "OPT0020");
    assert!(
        errs[1].message.contains("entry 2 `INV1`"),
        "{}",
        errs[1].message
    );
}

#[test]
fn a_list_that_the_filters_empty_is_opt0001() {
    let libs = libset();
    let dont = DontUse::new(&["BUF*".to_owned()]).unwrap();
    let list = vec!["BUF1".to_owned()];
    let errs = usable_buffers(&libs, &list, &dont).unwrap_err();
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].code().as_str(), "OPT0001");
    let m = &errs[0].message;
    assert!(
        m.contains("`opt.buffers` = [BUF1]") && m.contains("`BUF1`: a pattern of `synth.dont_use`"),
        "{m}"
    );
    // The same filter on the default list names the library.
    let errs = usable_buffers(&libs, &[], &dont).unwrap_err();
    assert_eq!(errs[0].code().as_str(), "OPT0001");
    assert!(
        errs[0].message.contains("the buffers of the library set"),
        "{}",
        errs[0].message
    );
}

#[test]
fn the_width_in_sites_is_exact_or_none() {
    use craft_core::geom::Point;
    use craft_core::id::SiteId;
    use craft_db::library::{Site, SiteClass, Symmetry};
    use sc_opt::width_in_sites;

    let libs = libset();
    let mut m = libs.master(cell(&libs, "BUF1")).clone();
    let sites = [Site {
        name: "unit".into(),
        class: SiteClass::Core,
        size: Point { x: 460, y: 2720 },
        symmetry: Symmetry::default(),
    }];
    // No site: none.
    assert_eq!(width_in_sites(&m, &sites), None);
    m.site = Some(SiteId::new(0));
    m.size.x = 460 * 5;
    assert_eq!(width_in_sites(&m, &sites), Some(5));
    // Not a whole number of sites, and no width: none.
    m.size.x = 460 * 5 + 1;
    assert_eq!(width_in_sites(&m, &sites), None);
    m.size.x = 0;
    assert_eq!(width_in_sites(&m, &sites), None);
    // A site that is not in the list.
    m.size.x = 460;
    m.site = Some(SiteId::new(3));
    assert_eq!(width_in_sites(&m, &sites), None);
}

#[test]
fn a_cell_without_a_site_is_left_out_with_opt0090() {
    use sc_opt::site_widths;

    // The test library has no sites: every buffer is left out, in order, each with a note.
    let libs = libset();
    let cells = [cell(&libs, "BUF2"), cell(&libs, "BUF1")];
    let (kept, notes) = site_widths(&libs, &cells);
    assert!(kept.is_empty());
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0].code().as_str(), "OPT0096");
    assert!(notes[0].message.contains("`BUF2`"), "{}", notes[0].message);
    assert!(notes[1].message.contains("`BUF1`"), "{}", notes[1].message);
}
