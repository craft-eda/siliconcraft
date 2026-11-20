# fst-reader

Pinned third-party source, outside the SiliconCraft workspace. Keep the upstream copyright
lines and the BSD-3-Clause license. `UPSTREAM.md` records provenance and the complete local
delta. Do not apply SiliconCraft's package license or lint table.

- The read path never panics on file content, never allocates by a number read from the file and never prints. A new read goes through the checked reads of `io.rs` (`Bytes`, `read_bytes`, the checked `add` and `sub`) and `try_reserve`; a failed allocation is `ReaderError::NoMemory`, not a fault of the file. An LZ4 block is reserved and then decoded with `decompress_into`, never `decompress`.
- A change to the source is recorded in `UPSTREAM.md` in the same commit.
- The tests are in `crates/sc-wave/tests/it/fst_malformed.rs` and `fuzz.rs`: `nix develop -c cargo nextest run -p sc-wave`.
