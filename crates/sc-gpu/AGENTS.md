# sc-gpu

## Purpose

Layer 1, see `xtask/layers.toml`. Owns the device kernels of the workspace and their host side: today the kernels of the two routing stages of InstantGR (`kernels/pattern.cu`, BSD-3-Clause, adapted from the published source; `kernels/LICENSE`) behind `Session`: `pattern` (an L shape per tree edge), `congestion` (the nets on full edges and the congested GCells) and `detour` (a batch of nets again, over the detour graphs the caller built). `pattern_route` is the first stage alone. It holds the `unsafe` of the device calls (`src/device.rs`).

- Depends on `cudarc` only (Linux; the device library is loaded at run time, so the crate builds and links on a host without it). It uses no workspace crate.
- `sc-route` uses it for the `instantgr` engine of `route.global`.
- The build script compiles the kernels when `SC_NVCC` names the kernel compiler, to machine code for each device generation it lists. Without `SC_NVCC` the crate builds with no kernels.

## Invariants

- There is no CPU backend, by decision (global routing design page). A build without kernels, a host without the device library and a host without a device each give their own `GpuError`; nothing falls back.
- A caller in safe code cannot make a kernel leave its buffers: `check` bounds every count, every node, every parent and the route buffer of every net by what the kernels index, and `Session::open` runs it before any device call (`the_check_refuses_every_input_that_would_leave_a_buffer`); `check_detour` does the same for every batch of `Session::detour` and orders its nodes by depth (`the_detour_check_orders_the_nodes_by_depth_and_refuses_what_would_leave_a_buffer`). The length of a route over a detour graph is not known before the device ran: `detour_tree` drops an entry beyond the buffer of its net and sets a flag, and the session then gives an error for every later call, because the entry count of that net is no longer a bound. A new kernel argument needs its bound in `check` and its line in the `SAFETY` comment of the launch.
- `struct Grid` and `struct Dag` of `src/device.rs` equal those of `kernels/pattern.cu` field for field.
- The same inputs give the same routes on every run and device: a thread writes its own node or net, shared demand is added in steps of a half (exact in floats), and where threads compete for a slot of a detour graph the least cost wins and then the lowest node (`detour_road`). The sums `wire_length` and `overflow_cost` of the result are added in no fixed order and are for reports only.
- The lint table equals the workspace table, except `unsafe_code` is `deny` and three unsafe lints are added. `xtask/src/lints.rs` checks this in the gate.
- The device tests are ignored by default: they need a device and a build with `SC_NVCC` (`cargo test -p sc-gpu -- --include-ignored`).

## Recurring mistakes

- Do not hand a kernel the intermediate form only: a driver older than the compiler refuses it. The build script emits machine code per device generation.
- Do not change the arithmetic of a kernel without a measurement on the ISPD 2024 designs (`cargo xtask bench ispd2024 --engine instantgr`): the published scores are the reference, there is no CPU result to compare with.
