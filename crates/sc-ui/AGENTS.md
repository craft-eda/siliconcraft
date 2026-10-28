# sc-ui

Layer 6 native workstation shell and fixture panel content.

- Read-only fixture state is separate from design data and saved UI preferences.
- Shared docking, themes and native menu integration belong to sc-craft-adapter.
- Geometry and viewport transforms belong to sc-render.
- One selection value drives canvas, hierarchy and properties.
- No fake engine commands or implied live connection. Samples are labelled.
- Invalid saved settings remain untouched until an explicit Reset action.
- Tests exercise selection, console actions, settings validation and persistence.
