<div align="center">

<img src="assets/app-icon/siliconcraft-256.png" width="112" alt="The SiliconCraft icon">

# SiliconCraft

**From RTL to layout, proven correct, on every core.**

An open-source chip implementation tool, written in Rust.<br>
It turns your RTL into a placed, routed and timed layout, and proves every step right.

[![ci](https://github.com/craft-eda/siliconcraft/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/craft-eda/siliconcraft/actions/workflows/ci.yml)
[![Licence: Apache-2.0](https://img.shields.io/badge/licence-Apache--2.0-2f6f9f)](LICENSE)
[![Status: early development](https://img.shields.io/badge/status-early%20development-c77d2b)](#status)

[**Live demo**](https://demo.craft-eda.org) ·
[Getting started](https://docs.craft-eda.org/guide/getting-started/) ·
[Documentation](https://docs.craft-eda.org) ·
[Discussions](https://github.com/craft-eda/siliconcraft/discussions)

<a href="https://demo.craft-eda.org"><img src="docs/site/public/demo/workstation.webp" alt="The SiliconCraft workstation with the routed Ibex RISC-V core: the register file and the core in two colours, the hierarchy on the left, the layers on the right and the timing paths below"></a>

*The Ibex RISC-V core, from RTL to a routed layout in the open sky130 process.<br>
[**Open it in your browser**](https://demo.craft-eda.org): switch the metal layers, colour the blocks,
follow the worst timing path. Nothing to install.*

</div>

## Why SiliconCraft

- **Proven, not sampled.** Netlists are proven equivalent to your RTL. Independent solvers decide,
  and independent checkers verify the proofs.
- **Timing where it is decided.** Synthesis already sees placement, wires and timing, so the
  netlist is built for the layout it ends up in.
- **Built for millions of gates.** Every step uses every core, and the timer updates after an edit
  in microseconds.
- **Same input, same result.** On a laptop or a 128-core server, with 1 thread or 100.
- **No black boxes.** Every algorithm comes from a published paper, cited in the docs. Every setting
  names its default and where it comes from.
- **Shows you why.** Every message has a code and points to the object. See a failing path on the
  layout, or attach the GUI to a job that is still running.
- **Your files, as they are.** Liberty, LEF, DEF, SDC, Verilog and SystemVerilog, read without
  edits. What the tool ignores, it tells you.

## Getting started

A flow is a short Tcl script. This one takes a small counter from RTL to a routed layout in seconds:

```sh
siliconcraft run counter.tcl
```

And this one the RISC-V core of the demo, in a few minutes:

```sh
siliconcraft run flow.tcl
```

![The live view of siliconcraft run on the Ibex core: each step with its progress, up to the routed layout](docs/site/public/demo/tui.gif)

Both scripts are in the example kit, with the designs and the open sky130 cell library. Until the
first release, [build SiliconCraft and the kit from source](https://docs.craft-eda.org/contributing/#run-the-example-kit-from-source).
[Getting started](https://docs.craft-eda.org/guide/getting-started/) then explains each step, where
the results are and how to compare two runs.

## Documentation

- [Guide](https://docs.craft-eda.org/guide/getting-started/): how to run each step.
- [Reference](https://docs.craft-eda.org/reference/commands/): every command, setting, diagnostic and format.
- [Overview](https://docs.craft-eda.org/overview/) and the design pages: why it works the way it
  does, with sources.

## Status

SiliconCraft is in early development. Commands, flows, file formats and results change without
notice, and nothing is stable. Do not use it for production tapeouts.

## Contributing

Issues and pull requests are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) first; the rules
for code, tests and docs are in [AGENTS.md](AGENTS.md). Commits need a sign-off
(`git commit -s`). Questions go to [Discussions](https://github.com/craft-eda/siliconcraft/discussions)
(see [SUPPORT.md](SUPPORT.md)); report security problems as described in [SECURITY.md](SECURITY.md).
Everyone follows the [Code of Conduct](CODE_OF_CONDUCT.md). For anything else, write to
[hello@craft-eda.org](mailto:hello@craft-eda.org).

## Acknowledgements

SiliconCraft builds on published research, cited on every design page, and is checked against
open tools: OpenROAD, OpenSTA, Yosys, ABC, slang, CaDiCaL, certifaiger and others
(see [THIRD_PARTY.md](THIRD_PARTY.md)). The Ibex core is by
[lowRISC](https://github.com/lowRISC/ibex), and the cell library is the open
[sky130](https://github.com/google/skywater-pdk) library.

## Licence

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE); third-party code and data keep their
own licences ([THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES), [THIRD_PARTY.md](THIRD_PARTY.md)).
