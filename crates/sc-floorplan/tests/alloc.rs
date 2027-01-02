//! Pin name matching allocates nothing: it runs once per PG pin of the library masters, and a
//! counting allocator records every byte asked for while it runs.

#![allow(clippy::unwrap_used, reason = "a test panics on failure")]

use craft_alloc_probe::Counting;
use sc_floorplan::pdn::data::{PdnData, Supply, SupplyUse};
use sc_floorplan::pdn::glob;

#[global_allocator]
static ALLOC: Counting = Counting::new();

/// One test function, so that no other thread allocates while the matching is measured.
#[test]
fn matching_pin_names_allocates_nothing() {
    let data = PdnData {
        supplies: vec![
            Supply {
                net: "VPWR".into(),
                use_: SupplyUse::Power,
                pins: vec!["VPWR".into(), "VP?".into()],
            },
            Supply {
                net: "VGND".into(),
                use_: SupplyUse::Ground,
                pins: vec!["*G*D".into(), "VNB".into()],
            },
        ],
        ..PdnData::default()
    };
    let names = ["VPWR", "VPB", "VGND", "VNB", "KAPWR", "LOWLVPWR", "VDDIO_Q"];
    ALLOC.reset();
    let mut hits = 0u32;
    for _ in 0..100 {
        for n in names {
            hits += u32::from(glob("*W*R", n)) + u32::from(glob("V??D*", n));
            hits += u32::from(data.supply_of_pin(n).is_some());
        }
    }
    let total = ALLOC.total();
    assert_eq!(total, 0, "matching allocated {total} bytes");
    // `*W*R`: VPWR, KAPWR, LOWLVPWR; `V??D*`: VGND, VDDIO_Q is `V`, `D`, `D` so it does not;
    // a supply: VPWR, VPB, VGND, VNB.
    assert_eq!(hits, 100 * (3 + 1 + 4));
}
