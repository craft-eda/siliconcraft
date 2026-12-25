---
title: sc-gpu
description: The device kernels and their host side.
---

Layer 1.

`sc-gpu` owns the device kernels of the workspace and the code that runs them: the kernels of the two routing stages of InstantGR [@instantgr26], adapted from the published source under its BSD-3-Clause licence: an L shape per tree edge for every net, then the nets on full edges again over detour graphs that the caller builds. It holds the `unsafe` of the device calls.

It depends on `cudarc` only and uses no workspace crate. The device library is loaded at run time, so the crate builds on a host without one. [sc-route](/crates/sc-route/) uses it for the `instantgr` engine of `route.global`.

The kernels are compiled by the build script when `SC_NVCC` names the kernel compiler. There is no CPU backend ([decision](/design/routing/global-routing/#gpu)): a build without kernels, a host without the device library and a host without a device each give their own error.

Every entry point checks the sizes and index ranges of its inputs against what the kernels read and write before any device call, so a caller in safe code cannot make a kernel leave its buffers. The same inputs give the same routes on every run and device.
