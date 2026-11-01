# sc-ui

Layer 6 native workstation shell, local checkpoint and persistent live sessions, bounded net inspection and explicit sample panels.

- Empty startup, explicit samples and local checkpoint inspection have separate content paths.
- The session worker owns server processes, private temporary run directories, readiness, bounded stderr and reaping. Never perform that work or join a worker during the active UI event loop. An outer lifetime guard drains all owned server and proxy workers after the loop returns, including error and unwind paths.
- Use the reviewed sc-view client and sc-render scene; no checkpoint parser or database queries belong here.
- A full ObjectRef drives connected selection. Accept replies by connection/display identity and current viewport, page or selection request. Names never reconstruct identity.
- Retain one coherent scene while opening or staging another. Failed opens and disconnects never substitute sample data.
- Live opens require an explicit new persistent Work directory. Only the service claims it; the GUI never removes it. Resolve one policy for child and client, selecting two leases only when live lease_per_client is omitted.
- Poll one fixed SessionStatus at the negotiated cadence. Stage one exact candidate through the reviewed client and promote die, scene and inspection identity together. Pause retains displayed renewal; scoped expiry disables inspection while status transport remains usable.
- Poll one exact session/after/limit observation request at the negotiated cadence, including catch-up, paused geometry, expired inspection and hidden Diagnostics. Route its owned responses and errors before display handling. Only page.current supplies current activity; observations never promote geometry or replace Console terminals.
- Observation diagnostics coalesce by complete session/attempt/origin/task/sequence identity. Keep policy disposition separate from command acceptance, server gaps separate from GUI eviction, and unavailable final receipts separate from inferred policy execution. Drain recorded finals after sealing; completion alone is not a receipt.
- Observation rows and text use two fixed Client-charged banks. Admit temporary raw.decode backing first, borrow-project, destroy the page/error, then refund. Retain no decoded page or tree. The certificate covers these named owners, not ordinary egui frame/text/font caches or whole-process memory.
- Owner shutdown sends SIGTERM once, drains bounded nonblocking stderr through service completion, reaps, then finishes the proxy. There is no normal-close kill timeout.
- Coordinates are source DBU. Fit design uses a full-domain Die query. Fit selected uses exact same-key selected-object full geometry from its charged properties reply or existing SelectionObject/endpoint source, never clipped tile bounds. Explicit unavailable properties are authoritative; single-instance canvas selection needs no browse row or extra query.
- The connected Console discovers the complete registry and runs shared-parser lines through its Session's Client. Retain admitted input/catalog/completion or real charged errors/raw reports, never a transcript or sample command. One tracked off-UI parser spans retiring sessions; only actual thread completion permits replacement. Engine terminals do not install geometry.
- Static checkpoint inspection has no timing or metric analysis or routed geometry. The retained connected Console terminal supplies final command metrics to its Metrics panel. Live command geometry follows the existing paused/status/stage/promote path. Samples are explicit and labelled.
- Console TextEdit clears editor undo snapshots each paint, pre-admits its named IME text/state owners, and removes its owned Context/id state before refund. Preserve active input composition.
- Shared docking, themes and native menu integration belong to sc-craft-adapter.
- Geometry and viewport transforms belong to sc-render.
- Retain one charged journal History page or error and one exact display/lease/request guard. Next borrows its cursor only for a temporary request, retaining the incumbent page while pending. Hidden History adds no periodic polling. Display/lease replacement, expiry and disconnect invalidate it. show_rows and width-derived escaped Metrics excerpts bound actual egui input; full labels stay only in the charged page.
- Retain one charged net page. Net overlays borrow it; endpoint selection releases it and keeps only the selected endpoint's source geometry.
- One selection value drives canvas, hierarchy and properties.
- No fake engine commands or implied live connection. Samples are labelled.
- Invalid saved settings remain untouched until an explicit Reset action.
- The maintained ui-review helper waits for actual readiness and records source keys/properties with its native capture. No one-off capture scripts.
- Tests exercise request guards, selection, nonblocking process lifetime, mode separation, settings and persistence.
