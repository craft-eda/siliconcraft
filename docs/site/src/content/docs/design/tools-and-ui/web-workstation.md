---
title: Workstation in the browser
description: The native workstation over a static snapshot of a design, as plain files with no server.
---

The workstation runs in the browser over a snapshot of one design: a folder of plain files that any static host serves. There is no server and no second user interface. The page is the build of `sc-ui` for `wasm32-unknown-unknown`, with the same panels, canvas and request code as the window; only the transport and the driver of the requests differ. See [the native workstation](/design/tools-and-ui/native-workstation/) for the window and [the view server](/design/tools-and-ui/view-server/) for the routes.

## Why a snapshot works

The query routes of `siliconcraft serve` carry the content id in the path, and the answer to a request never changes. A file can therefore stand in for a request. A snapshot holds what the window asks for on a first look at a design: the metadata and status, the tiles of the layout groups, the pages of the hierarchy to a depth, and the timing summary and first paths when the server has a timer. A request without a file is answered with `404 not_in_snapshot` ("not served in this snapshot"), and the panel says so; nothing asks for it again. A clicked cell or net is marked on the canvas from the pick data of the tile, and its properties are not in the snapshot.

## Files

`webfiles::answer_file(method, path, body)` is the one function that maps a request to a file name: `a/<route>.json`, with a hash of the query and of the canonical JSON body (keys sorted) behind the route when there are any. The exporter and the browser transport both call it, so the parameters of a command are written once, in the panel that sends them. Tiles are `t/<group>/<z>/<x>/<y>`, the bytes the server sends. `index.json` lists every answer with its status and every tile that has content. It is how a missing file is known without a request (a static host may answer a missing file with a page and status 200), and how an empty tile (the server's 204) is told from a tile that exists: a tile that the index does not list is empty and costs no request.

## Export

`sc-ui --local CHECKPOINT --export-web DIR` opens the checkpoint through the same `Session` and `Connected` as the window, with a recording client under the session (`Api::recording`), and works the panels as a user does: the hierarchy opened a level at a time down to `--hier-depth` levels (every level by default) as long as at most `--hier-nodes` nodes are known (4,000 by default; a level is opened whole or not at all, in tree order, so the result does not depend on the order of the answers), the colours of the hierarchy (below), the timing panel shown, the first `--paths` paths selected. Whatever the panels ask is saved. An answer that only says that a job is still running is asked again until the job has ended, and the export fails if it does not end: a page over files would show it running for ever. The tiles of the layout groups are walked from the top tile down; a tile with no content has none below it. The export refuses a file that holds the checkpoint path, its own folder or the home folder, and two requests that get one file name.

## Colours of the hierarchy

The colours are the state of the one server, and a command changes it, so a snapshot holds them as states. The export runs "Colour by depth" at every level the hierarchy has (1 up to the last level, at most `--colour-depths`, 8 by default) and then "Clear colours", through `Hier::colour_depth_from` and `Hier::clear_all` that the buttons call, one after the other with nothing else running. Each state saves the answer of its command, the poll of its version, the colours of the rows and the tiles of its group `hier-<digest>` (a named group in the index; the groups are at most as many as the levels). A state that is made again in the browser (Apply 3, Apply 1, Apply 3) answers from the same files. The client never derives a colour; it reads the answers.

A request names one state and nothing else. The colour a row shows is asked as a fixed block of 200 nodes (`view.colour` with `shown_from`, the first node of the block) with the version of the state in `since`, by the desktop window too: a list of the rows on screen could never match a saved file. The recorder keeps the first answer to a command, so an answer that was on its way while the next state was made does not replace the one of its state.

In a snapshot the versions do not only grow. A state of a lower version than the window shows drops everything the window knew of the colours (this is also right for a server that started again), and an answer for a version other than the window's is dropped (older) or waits for the poll (newer).

## Transport and driver

A browser has no threads and no blocking fetch, and the session is not rewritten as async. `webnet::Store` holds the files that have arrived. A call whose file is not there starts one `fetch` and fails with `Fail::Pending`; the call is a pure read, so the driver runs the whole request again when `Store::generation` has moved. The pending state never reaches a panel: the driver (`session::Inline`) keeps the request queued and answers only when a run did not wait. It runs at most four requests per frame. The files a request read are dropped when it finishes (`Store::end_job`), so the memory is bounded by the requests in flight; the metadata and status are pinned. The tiles use the same store: `tiles::WebSource` fails with `PENDING`, a fetcher with no worker threads (`Fetcher` with 0 workers) parks such blobs until the store has a new file, and decodes at most eight blobs per frame on the frame itself. There is no watch of the status and no pulse: a snapshot does not change.

## Decisions

- **Static files, no server.** Cloudflare static assets allow 20,000 files per version on the free plan and 100,000 on the paid plan, 25 MiB per file, and answer a `Range` request with the whole file (so a packed file with an offset table does not work there). One file per tile and group therefore fits a design up to that many tiles with content, summed over the groups; a routed Ibex has 1,301, of which 362 are the colours of its hierarchy.
- **A pending failure and a rerun, not async.** The blocking client and the panels stay as they are. The cost is that a request with several dependent files runs once per file; each run is a few map lookups.
- **One path.** The web build has no other user interface and no second fetch layer: `Api` and `TileSource` have a snapshot implementation next to the HTTP one.
- **Crates.** `wasm-bindgen`, `wasm-bindgen-futures`, `js-sys` and `web-sys` (MIT or Apache-2.0) are in the lock file through eframe's web runner; `wasm-bindgen-cli` of the dev shell is the version of the lock file, and `cargo xtask web` checks that.

## Evidence

Measured on 2026-12-24. Ibex is `ibex.minimal` of the PULP corpus on sky130, routed, the last checkpoint of `cargo xtask bench corpus pnr` at `b95d28ad1`: 31,147 cells with the tap and fill cells, 11 metal and via layers. The other two are test fixtures of `sc-server`. Chromium 156 headless on a software GPU, files served by a local static server on 127.0.0.1.

| | Files | Size | Largest file | Tiles |
| --- | --- | --- | --- | --- |
| Ibex, routed, with the colours of its six levels | 1,349 | 8.8 MB | 119 KB (a tile) | 1,301 |
| Demo fixture (120 rows, 51,000 cells, one metal) | 823 | 1.8 MB | 40 KB (a tile) | 816 |
| Hierarchy fixture (25,201 cells, two modules) | 282 | 63 KB | 2.3 KB | 273 |

- Ibex was driven with the mouse: the routing layers, a zoom, a click on a net, "Colour by depth" at levels 1 and 3, "Clear colours", and the worst timing path in the Path Inspector and on the canvas.
- The page is `app/sc-ui_bg.wasm` of 19 MB (5.9 MB with gzip, 4.4 MB with brotli; the limit is 25 MiB per file) and `sc-ui.js` of 154 KB. The window is up 0.5 to 1.7 s after the start of the load from the local server.
- No real GPU was used.

WebGL2 was exercised through all of this. WebGPU starts, and then `wgpu` 30 fails on the first buffer that is created mapped (`createBuffer failed, size (36960) is too large for the implementation when mappedAtCreation == true`) in this headless Chromium with SwiftShader, although a page script creates such buffers and an `r8uint` texture on the same adapter without a failure. The cause is not found, so the page draws with WebGL2 unless the address has `?webgpu`.

## What would change it

- A design with more tiles than a host allows: one file per tile with all its groups (the frame format of `sc_tiles::frames`) has about a tenth of the files and fetches hidden layers too.
- A first view that needs more round trips than is bearable: a precomputed first view.
