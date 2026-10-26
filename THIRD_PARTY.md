# Third-party material

Published sources that the code cites as a reference. No source text is copied into the repo.

| Source | License | Use |
|---|---|---|
| Si2 LEF/DEF parser (`lef.y`, `def.y`), published by Si2 | Apache-2.0 | Cited as a reference for LEF and DEF statements that the Language References do not describe. |
| Limbo (`limbo/parsers/bookshelf`, pinned in `nix/limbo-src.nix`) | MIT | Source of the Bookshelf reader's inventory (`crates/sc-io/data/bookshelf-inventory.tsv`) and, built inside `cargo xtask` only, the oracle that checks the reader. Never linked into or shipped with the tool. |
| CIRCT (`comb` and `seq` dialects, commit `59b984a55383732e1b15eb5924c66b306574b21c`) | Apache-2.0 WITH LLVM-exception | Model for the semantics of the Word IR ops. Op names are our own. No code is copied. |

## Limbo notice

Copyright (c) 2016 Yibo Lin <yibolin@utexas.edu>, University of Texas at Austin

The MIT License (MIT)

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
