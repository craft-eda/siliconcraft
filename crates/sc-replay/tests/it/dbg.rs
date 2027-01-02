#[test]
#[ignore]
fn dbg_nofunc() {
    let l = crate::common::sky130();
    for i in 0..l.cell_count() {
        let m = l.master(craft_core::id::LibCellId::new(i));
        for p in &m.pins {
            if p.direction == craft_db::library::PinDirection::Output
                && p.function.is_none()
                && !matches!(
                    p.use_,
                    craft_db::library::PinUse::Power | craft_db::library::PinUse::Ground
                )
            {
                println!("NOFN {} {} seq={}", m.name, p.name, m.seq.is_some());
            }
        }
    }
}
