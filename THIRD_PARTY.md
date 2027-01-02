# Third-party material

Published sources that the code cites as a reference. No source text is copied into the repo, except the files named in `THIRD-PARTY-NOTICES`, the data stored byte for byte as the table below says, and the copy of `fst-reader` in `third-party/fst-reader`.

Every stored data file, with its source and licence, is in `data-sources.toml` (checked by `cargo xtask data-sources`); this page keeps the notices of the third-party material that the table names.

| Source | License | Use |
|---|---|---|
| Si2 LEF/DEF parser (`lef.y`, `def.y`), published by Si2 | Apache-2.0 | Cited as a reference for LEF and DEF statements that the Language References do not describe. |
| Limbo (`limbo/parsers/bookshelf`, pinned in `nix/limbo-src.nix`) | MIT | Source of the Bookshelf reader's inventory (`crates/sc-io/data/bookshelf-inventory.tsv`) and, built inside `cargo xtask` only, the oracle that checks the reader. Never linked into or shipped with the tool. |
| slang v12.1 (commit `42710c788ce76cd08ce2080773e0b8286c428a05`, pinned in `nix/slang.json`, with the patch `nix/slang-interface-arrays.patch`) | MIT | Elaborates SystemVerilog in the slang worker (`workers/slang`), a separate binary that runs as a worker process and is never linked into the tool. The Linux release archives carry the worker (`libexec/siliconcraft/`) and the licence texts of slang and its bundled parts (`share/doc/siliconcraft/licenses/`). Bundled parts keep their own licences under `LICENSES/` in the slang source. |
| GHDL 6.0.0 (nixpkgs package `ghdl-mcode`) | GPL-2.0-or-later | Elaborates VHDL in the GHDL worker (`workers/ghdl`, `sc-ghdl-worker`), a separate Landlock-sandboxed binary that runs as a worker process and is never linked into the tool. |
| IEEE 1076 VHDL packages (`opensource.ieee.org/vasg/Packages`, tag 1076-2019, commit `16a012320947d378611cc7457f64ed76cb52bac4`), carried by the crate `downto-stdlib` of `craft-eda/downto` | Apache-2.0; the LOG function of `math_real-body.vhdl` also BSD-3-Clause (Regents of the University of California) | Built as text into every binary that links `craft-downto`: the IEEE library that `downto` analyses VHDL against. Not stored in this repository. The notice is in `THIRD-PARTY-NOTICES`. |
| OpenSTA (The-OpenROAD-Project/OpenSTA, commit `bc7af6f02679074eaf43657488ca117c05f98eed`, pinned in `nix/opensta.nix`) | GPL-3.0 | External timing reference. Built by nix, available only in `nix develop .#bench`, and only run as a separate process by `cargo xtask bench`. Never linked into or shipped with the tool. |
| OpenROAD (commit `6556255d82c707820dd400e9b8cf331b378b735e`, pinned in `nix/openroad.nix`) | BSD-3-Clause | External timing reference, used like OpenSTA. Its `src/sta` copy of OpenSTA is GPL-3.0 and its submodules keep their own licences. Never linked into or shipped with the tool. |
| Yosys 0.70 (tag `v0.70`, nixpkgs package `yosys`), with the ABC copy it carries (`YosysHQ/abc`, commit `6c5104934c90eb3cdef9ea063318f7588908a185`) | ISC (Yosys), University of California permissive licence (ABC) | Reference synthesis flow (`bench/reference/synth.ys`), run by `cargo xtask bench` in `nix develop .#ref`. Its `yosys-abc` binary is also the `abc` worker of the stage `logic_opt` (`nix/sc-workers.nix`, available in `nix develop .#synth`), pinned by its blake3 digest. Both run only as separate processes and are never linked into or shipped with the tool. The ABC notice below applies to the worker. |
| ABC (`berkeley-abc/abc`, commit `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`, pinned in `nix/abc.nix`) | University of California permissive licence | The ABC of `cargo xtask oracle logic` (`nix develop .#ref`). A separate process, never linked into or shipped with the tool. The ABC notice below applies. |
| Verilator 5.052 (nixpkgs package `verilator`) | LGPL-3.0-only or Artistic-2.0 | Simulator of the cell model checks and the waveform reader measurement: it translates the models of the cells to C++, which `cargo xtask bench` builds and runs in its work folder. Available only in `nix develop .#ref`, only a separate process, never linked into or shipped with the tool. |
| certifaiger (commit `ba86b456c32464929c9457450922cd88b4216afc`, pinned in `nix/certifaiger.nix`) | MIT | Independent checker of the safety certificates of the equivalence check, run by `siliconcraft equiv` in `nix develop .#synth` and `.#ref`. Built without its downloads: its dependencies are the pinned inputs below. Only a separate process, never linked into or shipped with the tool. |
| lrat-trim (commit `adba6e61368e91957c79bf952b29800f05dbee51`, `rel-0.2.1-rc2-9-gadba6e6`, pinned in `nix/lrat-trim.nix`) | MIT | Checks the LRAT proofs of CaDiCaL for certifaiger. Only a separate process, never linked into or shipped with the tool. |
| aiger tools (`arminbiere/aiger`, development commit `039ec1a2cc37d3093ac35c4b6df65336b346f409`, pinned in `nix/certifaiger.nix`) | MIT | `aigsplit`, `aigtocnf`, `aigsim` and the other tools that the `check` script of certifaiger runs, and the library certifaiger links. Only separate processes, never linked into or shipped with the tool. |
| runlim (commit `188f1e07fa233b787589900e0184092b49167706`, pinned in `nix/certifaiger.nix`) | MIT | Resource limiter that certifaiger's `limit` script runs. Only a separate process, never linked into or shipped with the tool. |
| CaDiCaL 3.0.1 (nixpkgs package `cadical`) | MIT | SAT solver of the certificate checker of the equivalence check, and of certifaiger (`--lrat`). Only a separate process, never linked into or shipped with the tool. |
| Aeneas with Charon (commits `f06cd91e15348b9f52dd41a932ba96f5c3cfbb95` and `bea3fcc27f625ee05ffe2a1acd1d761e8d2f32b9`, pinned in `nix/aeneas.nix`), its Lean library and Mathlib (`crates/craft-lrat/lean/lake-manifest.json`) | Apache-2.0 | Translate the proved modules of `craft-lrat` and `craft-blast` to Lean, and the library that their proofs use. Only in `nix develop .#proof`, never linked into or shipped with the tool. |
| Lean 4.38.0-rc2 (release of `leanprover/lean4`, pinned in `nix/lean-aeneas.nix`) | Apache-2.0 | Checks the proofs of `craft-lrat` and `craft-blast`. Only in `nix develop .#proof`, never linked into or shipped with the tool. |
| FLUTE lookup tables `POWV9.dat` and `POST9.dat` (FLUTE 3.1 as received in FastRoute 4.1, from OpenROAD `src/stt/src/flt/etc` at commit `6556255d82c707820dd400e9b8cf331b378b735e`, stored in `crates/sc-steiner/data/flute`), and the FLUTE algorithm (C. Chu and Y.-C. Wong, IEEE TCAD 27(1):70-83, 2008) | BSD-3-Clause | Data of the Steiner tree builder `sc-steiner`. Stored in this repository byte for byte (`crates/sc-steiner/data/flute`, with the two notices below as its `LICENSE`) and embedded into the binary with `include_bytes!`, so the two notices below ship with it. The table lookup (`lookup` in `flute.rs` of `sc-steiner`) follows OpenROAD `src/stt/src/flt/flute.cpp` (BSD-3-Clause), function `flutes_low_degree` (`flutes_LD` in FLUTE 3.1), for the table conventions: gap numbering, node numbering and the swap of the top pair. The net breaking, the refinement and the Prim-Dijkstra tree are written from the papers. |
| OpenROAD SPEF writers (`src/rcx/src/extSpef.cpp` and `src/dbSta/src/SpefWriter.cc` at commit `6556255d82c707820dd400e9b8cf331b378b735e`) | BSD-3-Clause | Reference for the SPEF syntax that `sc-io` writes (`crates/sc-io/src/spef`), since IEEE Std 1481 is not held: header, name map, node names, escaping, direction letters, unit words. No code is copied. The OpenROAD notice below applies to it and to the FLUTE tables. |
| Code compiled into the slang worker through the slang v12.1 source: `external/expected.hpp` (expected lite) and `external/boost_unordered.hpp`, `external/boost_concurrent.hpp`, `external/boost_regex.hpp`; Boost 1.91.0 through `SLANG_USE_SYSTEM_BOOST` in the Nix build, and the header-only boost regex (`MikePopoloski/regex`, tag `boost-1.91.0`) in the release build | BSL-1.0 | Headers and libraries of the slang worker only. Never linked into the tool. The Linux release archives carry the licence text of boost regex. |
| Ibex (lowRISC/ibex, commit `a896ef22777a40ad3f5a2a3b97fecd5116480c4c`, `nix/ibex-src.nix`), EPFL combinational benchmarks (lsils/benchmarks, commit `82d8cc6910419298e713a46644ed59fd3df53038`, `nix/epfl.nix`), sv-tests (chipsalliance/sv-tests, commit `db159ad8e9cbbd62036569d240153f753258f640`, `nix/sv-tests.nix`) | Apache-2.0, MIT, ISC (per file header) | Test inputs of the RTL frontend corpus (`bench/frontend`). Fetched by nix into the `synth` shell, never stored in this repository and never linked. |
| pulp-platform/common_cells (v1.40.0, commit `1281545696eb3fcba50ec5b4275993476a3c710e`, `nix/common-cells-src.nix`) | Solderpad Hardware License 0.51 (`LICENSE`) | Test input of the RTL frontend corpus design `cdc-fifo-gray` (`bench/frontend/common-cells.toml`): the clock domain crossing FIFO and the cells and headers it uses. Fetched by nix into the `ref` shell, never stored in this repository and never linked. Ibex (above) is also an input of `ibex-small` and `ibex-small-icg` of the same corpus (`bench/frontend/ibex.toml`) and comes with the `ref` shell too. |
| ISPD 2005 placement contest benchmarks (`nix/ispd2005.nix`) and scripts `hpwl.pl`, `legal2.pl` (`nix/ispd2005-scripts.nix`), from the contest page www.ispd.cc/contests/05 | None stated | Test inputs and reference checkers of the placement benchmarks. Fetched by nix into the `bench` shell, run only as processes by `cargo xtask bench`, never stored in this repository, never linked or shipped. |
| `external/BS_thread_pool.hpp` of slang v12.1 | MIT | Thread pool header compiled into the slang worker only. |
| fmt 12.2.0, mimalloc 3.5.3, toml++ 3.4.0 (nixpkgs pins in the Nix build; commits of `nix/slang.json` in the release build, where they are linked statically into the slang worker) | MIT | Libraries of the slang worker only. Never linked into the tool. The Linux release archives carry their licence texts. |
| CIRCT (`comb` and `seq` dialects, commit `59b984a55383732e1b15eb5924c66b306574b21c`) | Apache-2.0 WITH LLVM-exception | Model for the semantics of the Word IR ops. Op names are our own. No code is copied. |
| `queries/highlights.scm` of tree-sitter-systemverilog 0.4.1 (`github.com/gmlarumbe/tree-sitter-systemverilog`) | MIT | Copied unmodified to `crates/craft-cli/src/highlight/highlights.scm`: the highlight query for the colours of RTL snippets (feature `highlight`). A test compares it with the file of the crate in `Cargo.lock`. |
| fst-reader 0.17.1 (crates.io, commit `209e9243a8de2cbfac735727d2f5eca667239ead`), copied to `third-party/fst-reader` with a rewritten read path | BSD-3-Clause | The FST reader of `craft-wave`, linked into the tool. The read path has the checks that a reader needs (no panic, no allocation by a number of the file); `third-party/fst-reader/UPSTREAM.md` lists every change. Its notice is in `third-party/fst-reader/LICENSE` and below. |
| InstantGR (cuhk-eda/InstantGR, commit `cfce09f1d089272870a7754054cea4799e7bfa5f`), the kernels of its two routing stages (`src/graph.hpp`, `src/Lshape_route.hpp`, `src/Lshape_route_detour.hpp`) adapted to `crates/sc-gpu/kernels/pattern.cu` | BSD-3-Clause | The device kernels of the `instantgr` engine of `route.global`, compiled when `SC_NVCC` is set and then linked into the tool as data. The file keeps the copyright line and `crates/sc-gpu/kernels/LICENSE` the licence text; the host code is our own, of which the batches (`crates/sc-route/src/instantgr.rs`) and the detour graph (`crates/sc-route/src/instantgr/detour.rs`) follow `src/database_cuda.hpp` of the source. |

## Limbo notice

Copyright (c) 2016 Yibo Lin <yibolin@utexas.edu>, University of Texas at Austin

The MIT License (MIT)

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## ABC notice

ABC: System for Sequential Synthesis and Verification

http://www.eecs.berkeley.edu/~alanmi/abc/

Copyright (c) The Regents of the University of California. All rights reserved.

Permission is hereby granted, without written agreement and without license or royalty fees, to use, copy, modify, and distribute this software and its documentation for any purpose, provided that the above copyright notice and the following two paragraphs appear in all copies of this software.

IN NO EVENT SHALL THE UNIVERSITY OF CALIFORNIA BE LIABLE TO ANY PARTY FOR DIRECT, INDIRECT, SPECIAL, INCIDENTAL, OR CONSEQUENTIAL DAMAGES ARISING OUT OF THE USE OF THIS SOFTWARE AND ITS DOCUMENTATION, EVEN IF THE UNIVERSITY OF CALIFORNIA HAS BEEN ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

THE UNIVERSITY OF CALIFORNIA SPECIFICALLY DISCLAIMS ANY WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE. THE SOFTWARE PROVIDED HEREUNDER IS ON AN "AS IS" BASIS, AND THE UNIVERSITY OF CALIFORNIA HAS NO OBLIGATION TO PROVIDE MAINTENANCE, SUPPORT, UPDATES, ENHANCEMENTS, OR MODIFICATIONS.

## slang notice

Copyright (c) 2015-2026 Michael Popoloski

The MIT License (MIT)

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## OpenROAD notice (FLUTE tables and SPEF writer reference)

BSD 3-Clause License

Copyright (c) 2018-2025, The OpenROAD Authors.
All rights reserved.

Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met:

1.  Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer.

2.  Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer in the documentation and/or other materials provided with the distribution.

3.  Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote products derived from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

The tables come from FLUTE 3.1, as received in FastRoute 4.1 from yuexu@iastate.edu on June 15, 2019, under the BSD-3 licence of the FastRoute website (`src/stt/src/flt/README.md` of OpenROAD; `AUTHORS` of OpenROAD lists Iowa State University). OpenROAD ships no copy of that licence text. The text below is the licence section of the FastRoute page `https://home.engineering.iastate.edu/~cnchu/FastRoute.html`, from the Internet Archive capture of 2020-07-21, fetched 2026-10-27.

## Iowa State University notice (FLUTE tables, FastRoute)

BSD 3-Clause License 

Copyright (c) 2018, Iowa State University
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

* Redistributions of source code must retain the above copyright notice,
this list of conditions and the following disclaimer.

* Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.

* Neither the name of the copyright holder nor the names of its
contributors may be used to endorse or promote products derived from this
software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS
IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO,
THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR
PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR
CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

## fst-reader notice

BSD 3-Clause License

Copyright (c) 2023, The Regents of the University of California
Copyright (c) 2024-2026, Cornell University

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

* Redistributions of source code must retain the above copyright notice, this
  list of conditions and the following disclaimer.

* Redistributions in binary form must reproduce the above copyright notice,
  this list of conditions and the following disclaimer in the documentation
  and/or other materials provided with the distribution.

* Neither the name of the copyright holder nor the names of its
  contributors may be used to endorse or promote products derived from
  this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
