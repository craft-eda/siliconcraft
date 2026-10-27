# FLUTE lookup tables

`POWV9.dat` and `POST9.dat` are the FLUTE lookup tables of degree 4 to 9 (FLUTE 3.1 as received in FastRoute 4.1). They are copied byte for byte from OpenROAD `src/stt/src/flt/etc` at commit `6556255d82c707820dd400e9b8cf331b378b735e`. `crates/sc-timing/src/wire/steiner/lut.rs` embeds them with `include_bytes!`. `LICENSE` holds the OpenROAD and Iowa State University notices.

| File | Size | sha256 |
| --- | --- | --- |
| `POWV9.dat` | 2.9 MB | `876eb7fd9b6e2f98fc4e5679545f7d563cf32dd44fd4b2c4b97893066bb3b699` |
| `POST9.dat` | 6.6 MB | `20455530e0eb52c5b0b0405e3ae25c20f9f1e9af00e2a70290136e1243f94d01` |

The test `embedded_tables_are_unchanged` in `lut.rs` pins the length and the blake3 hash of both files. `.gitattributes` marks them `-text`, so git never changes their line endings.
