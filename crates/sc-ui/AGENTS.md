# sc-ui

Layer 6 native workstation shell, local checkpoint sessions, bounded net inspection and explicit sample panels.

- Empty startup, explicit samples and local checkpoint inspection have separate content paths.
- The session worker owns server processes, private temporary run directories, readiness, bounded stderr and reaping. Never perform that work or join a worker during the active UI event loop. An outer lifetime guard drains all owned server and proxy workers after the loop returns, including error and unwind paths.
- Use the reviewed sc-view client and sc-render scene; no checkpoint parser or database queries belong here.
- A full ObjectRef drives connected selection. Accept replies by connection/display identity and current viewport, page or selection request. Names never reconstruct identity.
- Retain one coherent scene while opening or staging another. Failed opens and disconnects never substitute sample data.
- Coordinates are source DBU. Fit design uses a full-domain Die query; fit selected uses same-key SelectionObject geometry, never clipped tile bounds.
- Local inspection has no timing, metrics, routed geometry or command execution. Samples are explicit and labelled.
- Shared docking, themes and native menu integration belong to sc-craft-adapter.
- Geometry and viewport transforms belong to sc-render.
- Retain one charged net page. Net overlays borrow it; endpoint selection releases it and keeps only the selected endpoint's source geometry.
- One selection value drives canvas, hierarchy and properties.
- No fake engine commands or implied live connection. Samples are labelled.
- Invalid saved settings remain untouched until an explicit Reset action.
- The maintained ui-review helper waits for actual readiness and records source keys/properties with its native capture. No one-off capture scripts.
- Tests exercise request guards, selection, nonblocking process lifetime, mode separation, settings and persistence.
