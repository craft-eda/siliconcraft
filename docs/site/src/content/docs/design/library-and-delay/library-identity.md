---
title: Library identity and caching
---

## Decision

A compiled library has two hashes. They have different jobs.

- The **input hash** is the build cache key. It is the blake3 of the format version, the input files with their roles, the lib-build knobs and the tool build id. The cell LEF files are sorted by their own digest first, so the order they are given in does not matter. Paths are not hashed. A build is reused only when the input hash matches.
- The **body digest** is the identity of the library. It is the blake3 of the body bytes, stored in the file header as `body_blake3` and returned by `Library::digest`. Designs and checkpoint hashes name a library by this digest and never by the input hash.

The tool build id is part of the input hash and is not part of the body digest. The format version is 1 and the format is not yet stable, so there is no manual algorithm version: any change to the tool gives a new input hash and a rebuild.

## Evidence

- Correctness of caching. The fit and the readers are code, so a change to them can change the output without any change to the input files. A key made from the input files alone could return a stale library. Putting the tool build id in the key makes a stale hit impossible while the algorithms change often.
- No cascade of checkpoint hashes. A checkpoint hash covers the hash of its input. If that input were named by the input hash, every new tool build would change the hash of every downstream checkpoint, even when the library bytes did not change. With the body digest as the identity, a rebuild that gives the same bytes gives the same digest, and nothing downstream is invalidated. This holds for new tool builds. Any change to an input file, even whitespace, changes the input digests stored in the body and so the identity.
- Tests on the sky130 library: two builds with different tool versions have different input hashes, the same body digest and the same library; permuting the cell LEF files gives the same input hash and the same digest; changing one cell LEF changes the input hash.

## Revisit when

The format is declared stable. An explicit algorithm version could then replace the tool build id in the cache key, so that a change that does not touch the output also keeps the cache.
