# sc-ui

Layer 6 native workstation: docking panels, toolbar, preferences and the layout canvas over a design that `sc serve` gives it. Design page: `design/tools-and-ui/native-workstation.md`.

- Shared docking, themes and native menu integration belong to sc-craft-adapter. Styles, fill patterns and the viewport belong to sc-render.
- Everything that waits for the network (HTTP calls, starting a server, `ssh`) runs on a thread of `session.rs` or the fetch threads of `tiles/`. The UI thread reads shared state, sends requests and takes answers. Never call the client from `ui()`.
- The window owns the processes it starts (`sc serve`, `ssh -L`, `ssh host sc serve`): they are stopped when the session is dropped and when opening fails or is cancelled. A new way to start a process goes through `session.rs` and gets a test with a fake program.
- A content id is never mixed on screen: `tiles::Core` fetches the new id in a second cache and replaces the one on screen in one step (`take_gpu_work().reset`). A dropped server keeps the cached tiles and marks the link down; failed tiles are retried no sooner than two seconds later.
- Tiles are fetched, cached and drawn per group (`Core::set_groups`): the placement group always, a technology layer only while it is on (`Connected::tech_on`). A hidden group is never requested; the groups of one tile that are not cached come in one request (`TileSource::get_many`, the batch route), each cached under its own key; the disk cache key and the fetch key include the group.
- No fake engine commands or implied connection. An unconnected panel says "Not connected"; timing panels say that the server gives no timing.
- Tests that need no window or GPU run everywhere (`tiles/tests.rs`, `session/tests.rs` with the real server of `sc-server`'s `testing` module and a fake `ssh`). The wgpu drawing is checked by eye.
- Invalid saved settings remain untouched until an explicit Reset action.
- The canvas, the tile renderer and its shader hold no colour literal: every colour and pattern is a token of `view_style::resolve` (a test reads the sources). A new colour is a role or a technology layer token, with its colour-vision check.
- Every view is composed from `kit/` (status bar, panel header, analysis state and its chip, controls, tables, overlay primitives, motion tokens) and never restyles a part. Durations come from `kit::motion` (120 ms UI, 250 ms camera, reduced motion sets both to 0); every "zoom to" goes through `Connected::zoom_to`, which starts the one `CameraTween`. An overlay takes its colours only from `view_style::overlay_style`; a new overlay colour is a token of `overlay_tokens` with a case in the colour-vision test, dark and light.
