//! The knob namespaces of placement. Each namespace has a struct that later work fills; none
//! has a knob yet, so none is registered and no command reads one.

/// Knobs of `place.global` (namespace `place.global`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GlobalKnobs;

/// Knobs of macro legalisation (namespace `place.mlg`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MlgKnobs;

/// Knobs of `place.detailed` (namespace `place.dp`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DpKnobs;

/// Knobs of timing-driven net weights (namespace `place.timing`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimingKnobs;
