# sc-ui

Layer 6 native workstation: docking panels, toolbar, preferences and the layout canvas over a design that `sc serve` gives it. Design page: `design/tools-and-ui/native-workstation.md`.

- Shared docking, themes and native menu integration belong to sc-craft-adapter. Styles, fill patterns and the viewport belong to sc-render.
- Everything that waits for the network (HTTP calls, starting a server, `ssh`) runs on a thread of `session.rs` or the fetch threads of `tiles/`. The UI thread reads shared state, sends requests and takes answers. Never call the client from `ui()`.
- The window owns the processes it starts (`sc serve`, `ssh -L`, `ssh host sc serve`): they are stopped when the session is dropped and when opening fails or is cancelled. A new way to start a process goes through `session.rs` and gets a test with a fake program.
- A content id is never mixed on screen: `tiles::Core` fetches the new id in a second cache and replaces the one on screen in one step (`take_gpu_work().reset`). A dropped server keeps the cached tiles and marks the link down; failed tiles are retried no sooner than two seconds later.
- No fake engine commands or implied connection. An unconnected panel says "Not connected"; timing panels say that the server gives no timing.
- Tests that need no window or GPU run everywhere (`tiles/tests.rs`, `session/tests.rs` with the real server of `sc-server`'s `testing` module and a fake `ssh`). The wgpu drawing is checked by eye.
- Invalid saved settings remain untouched until an explicit Reset action.
