---
title: Native workstation
description: The native shell and its canvas on the tile pyramid of a served design.
---

The native workstation is the shell of menus, docking panels, toolbar and preferences on the shared application UI [@craft-application-ui; @craft-libs-ui], with a layout canvas over a design that a server (`sc serve`, see [the view server](/design/tools-and-ui/view-server/)) gives it. It holds no database: everything it shows comes from HTTP, and a window that is not connected says "Not connected".

## Responsibilities

| Component | Owns |
| --- | --- |
| `sc-ui` | The shell, the panels, the toolbar, the preferences, the canvas and its tile cache, the client of the server and the processes it starts |
| `sc-render` | Presentation styles, fill patterns and the viewport |
| `sc-craft-adapter` | Shared native menus, docking and window facilities |

The panel layout persists through eframe storage. A saved layout that cannot be read is kept until the user resets it.

## Opening a design

*Open* (File menu, the home button, `Ctrl/Cmd+O`) asks for one of three things.

- **A checkpoint here.** The workstation starts `sc serve CHECKPOINT --run DIR` (with `--live --work DIR` to run commands) in a private temporary run directory, reads the one JSON line the server prints (it names the socket and gives the content id) and connects. The process is owned by the window: it gets SIGTERM, then SIGKILL after two seconds, when the design is closed, when another is opened, when the window closes (also while a design is still opening: the window waits for the open to stop what it started) and when opening fails. A design that is closed or replaced is stopped on a thread of its own, never on the UI thread.
- **A server on another machine.** The workstation runs `ssh -N -o ExitOnForwardFailure=yes -o ServerAliveInterval=15 -L <local socket>:<run dir>/session.sock host`, optionally after `ssh host sc serve ...` that starts the server there (the first line of that process gives the remote socket). It waits until the forwarded socket answers, owns both processes and stops them like the local one; if the forward ends first, opening fails with that reason and nothing stays running.
- **A socket.** The socket of a server that somebody else runs; nothing is owned.

An open runs on its own thread and can be cancelled; a checkpoint of millions of cells loads for minutes, and the window stays alive meanwhile. `sc-ui --local CHECKPOINT [--live]`, `--socket PATH` and `--remote HOST RUN_DIR [--start CHECKPOINT [--live-work DIR]]` open at start.

## What is on screen

```mermaid
flowchart LR
  ui["UI thread: draw, input"] -->|"requests"| w["job threads (2)"]
  w -->|"answers"| ui
  s["status long poll"] -->|"new content id"| ui
  p["pulse: activity, history, observations"] --> ui
  f["fetch threads (16)"] -->|"decoded tiles"| ui
  ui -->|"wgpu callback"| gpu["GPU"]
  w --> srv["sc serve"]
  s --> srv
  p --> srv
  f --> srv
```

Nothing that waits for the network runs on the UI thread: the UI reads shared state, sends requests and takes answers.

- **Canvas.** The tiles of the content id on screen: the camera (centre in DBU, scale) decides the level and the tiles that cover the view; tiles are fetched nearest to the centre first, requests for tiles that left the view are dropped before they are sent, and a missing tile is drawn from its nearest cached ancestor, clipped to the tile's area, so the view has no hole. The camera, the scissors of the tiles and the shader all use the viewport that egui gives the paint callback (each edge rounded on its own), a scissor edge is the first pixel centre at or past the tile edge, and the offset of a tile from the camera is passed as two f32 values, so neighbouring tiles meet at one pixel edge at any zoom and leave no seam; a raster quad reaches two pixels past its tile, so the scissor alone decides which pixels a tile covers. The die outline, the highlights and the selection are cut to the canvas in f64 before they become f32 points, so they stay exact at 1000 points per DBU, and a label is centred on the visible part of its cell. Vector tiles are instanced rectangles, raster tiles are textures of coverage coloured in the shader (the coverage is scaled by the mean alpha of a box of the typical size of the layer at the current scale, and the drop of coverage towards a neighbour is drawn in the outline colour, so the level where a layer turns to vectors keeps its brightness and its edges), both uploaded once. Colours come from the roles of the layer scheme (rows, blockages hatched, instances, pins and I/O pins, selection, highlight, text), so the canvas follows the theme and the scheme; it has no colour of its own. The placement layers are always shown; a technology layer (pins, obstructions and wires of a metal layer, the vias of a cut layer) is a group of tiles that is hidden by default (so the default view does not draw or pick cell pins), fetched and cached (memory and disk, keyed by content id and group) only while its checkbox in the layer panel is on, and drawn in its own colour above the placement layers, bottom to top. Colours and patterns come from the token set of the layer scheme selected in the layer panel (generated or classic, see [Layer colours and fill patterns](/design/tools-and-ui/layer-colours/)): the hue follows the layer order, the hatch the preferred routing direction, a cut layer is an outline with a cross in the hue of the metal below. The layer panel lists the technology layers in library order with a switch per layer, show all and hide all, and under a metal layer that is on a switch per kind that has content on it (pins, wires, obstructions); these only change what is drawn and picked, not what is fetched. A cut layer has no sub-switch: its row shows the cut and the enclosures of its vias, which are drawn under the cut with the colour and pattern of the metal below and above it. A switch per layer replaces its pattern with dense dots. The number keys 1 to 9 and 0 (the tenth) toggle the routing layers counted from the bottom of the stack, each together with the cut layer just above it, so both end on or both end off; the layer panel shows the key on each routing layer. They act only when no text field has the keyboard and no modifier is held. Technology layers stay hidden by default so that the default view costs what a placement view costs (bandwidth first). Instance names are drawn above everything. Switching one on fetches its blobs with the usual priority, the nearest cached ancestor of the group drawn meanwhile. The tools are select (click picks, drag pans), pan and zoom (click zooms in, with Shift or Alt out); the wheel and the pinch zoom around the pointer, from half the fit up to 1000 screen points per DBU; the status bar shows the zoom relative to the fit (100% is the whole die, 1600% is 16 times closer); `F` and the toolbar fit the die.
- **Picking** is on the CPU over the decoded vector tiles of the groups that are on, the topmost layer first, preferring pins, then I/O pins, vias, wires, instances, blockages and rows among the kinds that are switched on, with a three-pixel tolerance. A hidden layer or kind is not picked; obstructions have no object and are not picked. A picked instance or pin asks the server for its properties (name, module, master, box, placement, net) and draws its box. A picked wire or via selects its net: the properties of the net and the net highlight.
- **Net highlight.** *Show net* (from the properties of a pin or from a search result) asks `net/{id}` for the endpoints and draws the box of every instance that has a pin on the net, with the list of ends in the properties panel.
- **Hierarchy and search.** The hierarchy is read lazily, one page per node, and a search is paged by cursor; both ask the content id on screen.
- **Console, history, diagnostics.** The console takes `command-id {json parameters}`, `undo`, `redo` and `cancel`; the answer (outcome, recovery, readiness, output, diagnostics) is printed. The history panel shows the accepted commands with their state and the undo and redo buttons; the diagnostics panel shows the live events of the session, a failed rebuild of the pyramid and a session that stopped. On a server that was not started with `--live` these are disabled with the reason. The timing panels say that the server gives no timing.

## A new content id

When the server publishes a new content id the window does not clear anything. It starts a second cache for the new id, takes over the tiles that the status says did not change (`changed_tiles`; with no list every tile is fetched again) and fetches the rest in the background with the same camera. The old id stays on screen, whole, until every tile the view needs is known for the new one; then the new cache replaces the old one in one step (the GPU drops the old tiles and takes the new ones in the same list of work), so a frame never shows tiles of two ids. The core keeps every GPU operation until the paint callback that carried it says it was applied and sends the list again until then; the list names the content id, and a GPU that holds another id clears itself first, so a dropped callback cannot leave holes or tiles of the old id. The selection, the hierarchy and the net on the overlay are asked again for the new id.

## A server that goes away

A thread long-polls the status with the epoch it knows; when a call fails the link is marked down with the reason, the thread retries with a short pause and the window shows "Disconnected" on the canvas and in the status bar. The tiles in memory stay on screen and keep being drawn; requests for tiles that are not cached fail, are counted, and are asked for again no sooner than two seconds later. When the server answers again with the same content id nothing is switched; with another one the switch above runs.

## The disk cache

Compressed tiles are kept under the user cache directory (`~/Library/Caches/siliconcraft/tiles` on macOS, `$XDG_CACHE_HOME` or `~/.cache` elsewhere; `SC_UI_CACHE` overrides), one folder per content id, written beside their final name and renamed. A tile that is on disk never touches the network, and a tile that the server does not have is stored as an empty file. When a design is opened the cache is cut to 4 GiB by removing the folders of other content ids, oldest first. A tile on disk that does not decode is deleted and fetched again. Folders and files are for the user only, a content id from the server is used in a path only when it is 64 lowercase hex digits, and the cache is pruned on a thread of its own. The decoded tiles in memory are bounded to 512 MiB for the pyramid on screen and the same again for one that is being fetched to replace it.

## Decisions

- **One client for the server's API.** The window uses the HTTP API only, over the session socket; the same routes serve Python and agent front ends. The decision against a second protocol or an in-process database is that the viewer then works the same on a laptop and over a forward, and that a dead server cannot take the window with it.
- **Blocking HTTP on threads.** The client is the small blocking HTTP/1.1 client of `sc-tiles` with keep-alive connections for tiles and a connection per JSON call. An async runtime in the UI would add a runtime and a second way to wait for no gain, since the number of requests in flight is small and bounded by the thread counts.
- **Evidence.** The tile viewer was measured on the route bench before the move (see [the tile pyramid](/design/tools-and-ui/view-tiles/)); the cache switch, the disconnect and the processes are pinned by tests that need no window: the switch with a scripted source (the old id stays on screen while a tile of the new one is held back; one request for one changed tile), the reconnect with a real server killed and started again, the processes with a fake `ssh`, the disk cache with a counting source. The drawing itself (wgpu) is checked by eye on a machine with a display; it is not covered by a test.
- **What would change it.** Timing views need a timing endpoint on the server first. A design whose pyramid is too large for a full rebuild after each command needs dirty rectangles on the server, which the window already allows through `changed_tiles`.
