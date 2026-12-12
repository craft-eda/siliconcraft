# SiliconCraft

> [!WARNING]
> **Status: early development.** SiliconCraft changes fast. Commands, flows, file formats and
> results change without notice, and nothing is stable. Do not use it for production tapeouts.

**From RTL to layout, proven correct, on every core.**

SiliconCraft is an open-source chip implementation tool written in Rust. It turns your RTL into a
placed, routed and timed layout, and proves every step right.

![The live view of siliconcraft run on the Ibex RISC-V core: RTL to a routed layout in one flow](docs/site/public/demo/tui.gif)

- **Stop hoping your netlist is right. Know it.** Every netlist is proven equivalent to your RTL.
  Independent solvers decide, and independent checkers verify every proof. No sampling, no
  "looks fine".
- **Timing closes where it's decided.** Synthesis already sees placement, wires and timing, so
  your netlist is built for the layout it ends up in instead of being patched afterwards.
- **Fast enough to try things.** Built for designs of millions of gates. Every step uses every
  core, and the timer updates after an edit in microseconds. Ask "what if" and get an answer
  before your coffee is cold.
- **Same input, same result. Every time.** On a laptop or a 128-core server, with 1 thread or 100.
  Bisect a regression, reproduce a bug, trust a comparison.
- **Nothing is a black box.** Every algorithm comes from a published paper, cited in the docs.
  Every setting is documented with its default and where that default comes from. Disagree?
  Change it.
- **See why, not just what.** Every message has a code and points to the object. Search the
  whole design in milliseconds, see a failing path on the layout, and attach the GUI to a job
  that's still running.
- **Your files, as they are.** Liberty, LEF, DEF, SDC, Verilog and SystemVerilog, read without
  edits. Anything the tool ignores, it tells you.

## Build

Install a release (Linux x86_64 and aarch64, macOS Apple silicon; available from the first
release):

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://craft-eda.org/install.sh | sh
```

It installs below `~/.local/share/siliconcraft` and links `~/.local/bin/siliconcraft`.

Or build from source with [Nix](https://nixos.org/download/), which brings every tool the build
needs (see [Build from source](https://docs.craft-eda.org/contributing/#build-from-source)):

```sh
git clone https://github.com/craft-eda/siliconcraft
cd siliconcraft
nix develop
cargo build --release -p sc-cli
```

This builds `target/release/siliconcraft`. The [install page](https://docs.craft-eda.org/guide/install/)
has the platforms. Then follow
[Getting started](https://docs.craft-eda.org/guide/getting-started/): compile a library, run a flow,
look at the result.

## Documentation

- [Guide](https://docs.craft-eda.org/guide/getting-started/): how to run each step.
- [Reference](https://docs.craft-eda.org/reference/): every command, setting, diagnostic and format.
- [Overview](https://docs.craft-eda.org/overview/) and the design pages: why it works the way it
  does, with sources.

## Contributing

Issues and pull requests are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) first; the rules
for code, tests and docs are in [AGENTS.md](AGENTS.md). Commits need a sign-off
(`git commit -s`). Questions go to [Discussions](https://github.com/craft-eda/siliconcraft/discussions)
(see [SUPPORT.md](SUPPORT.md)); report security problems as described in [SECURITY.md](SECURITY.md).
Everyone follows the [Code of Conduct](CODE_OF_CONDUCT.md).

## Acknowledgements

SiliconCraft builds on published research, cited on every design page, and is checked against
open tools: OpenROAD, OpenSTA, Yosys, ABC, slang, CaDiCaL, certifaiger and others
(see [THIRD_PARTY.md](THIRD_PARTY.md)).

## Contact

Questions go to Discussions and bugs to issues. For anything else, write to
[hello@craft-eda.org](mailto:hello@craft-eda.org).

## Licence

Apache-2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE); third-party code and data keep their
own licences ([THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES), [THIRD_PARTY.md](THIRD_PARTY.md)).
