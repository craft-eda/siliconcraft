//! ECSM groups are not read: none of the published references at hand (suite R-2020.09 and the
//! three CCS guides) describes them, so the inventory has no ECSM row and the reader writes none
//! from memory. When a reference is added, this test fails and the groups are implemented.

use craft_format::coverage::parse_inventory;

#[test]
fn the_inventory_has_no_ecsm_rows() {
    let items = parse_inventory(craft_liberty::INVENTORY).unwrap();
    let ecsm: Vec<String> = items
        .iter()
        .filter(|i| i.name.to_ascii_lowercase().contains("ecsm"))
        .map(|i| i.name.to_string())
        .collect();
    assert!(
        ecsm.is_empty(),
        "ECSM rows now exist, implement them: {ecsm:?}"
    );
}

#[test]
fn the_construct_table_has_no_ecsm_rows() {
    let rows: Vec<&str> = craft_liberty::CONSTRUCTS
        .iter()
        .filter(|c| c.name.to_ascii_lowercase().contains("ecsm"))
        .map(|c| c.name)
        .collect();
    assert!(
        rows.is_empty(),
        "ECSM rows in the construct table: {rows:?}"
    );
}
