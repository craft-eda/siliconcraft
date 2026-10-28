fn main() -> eframe::Result {
    let options = sc_ui::native_options();
    eframe::run_native(
        "SiliconCraft",
        options,
        Box::new(|cc| Ok(Box::new(sc_ui::Workstation::new(cc)))),
    )
}
