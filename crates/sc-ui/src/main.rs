fn main() -> Result<(), Box<dyn std::error::Error>> {
    let startup = sc_ui::Startup::parse(std::env::args_os().skip(1))?;
    if startup.help {
        println!(
            "SiliconCraft native workstation\nUsage: sc-ui [--checkpoint PATH] [--sc PATH] [--live --command-run WORK]\nLive mode requires a checkpoint and a new persistent Work directory. Accepted work remains after closing."
        );
        return Ok(());
    }
    let options = sc_ui::native_options()?;
    sc_ui::with_local_shutdown(|workers| {
        eframe::run_native(
            "SiliconCraft",
            options,
            Box::new(move |cc| {
                Ok(Box::new(sc_ui::Workstation::with_startup(
                    cc, startup, workers,
                )))
            }),
        )
    })?;
    Ok(())
}
