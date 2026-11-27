//! The finishing commands: steps that complete a placed or routed design, `finish.fillers`.

mod fillers;

/// Adds the finishing commands to `reg`.
pub(crate) fn add_all(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    fillers::add(reg);
}
