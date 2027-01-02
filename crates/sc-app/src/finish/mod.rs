//! The finishing commands: steps that complete a placed or routed design, `finish.fillers`.

mod fillers;

/// Adds the finishing commands to `reg`.
pub(crate) fn add_all(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    fillers::add(reg);
}
