---
title: View protocol
---

The view protocol uses a versioned binary frame around JSON [@rfc8259] and tile payloads. Version 1 uses little-endian integers and no compression. A frame begins with `SCVW`, major and minor `u16` values, a kind byte, a zero flags byte, two zero reserved bytes, payload length `u32`, and request ID `u64`. The payload limit is 8 MiB; the resolved configuration can set a lower frame or JSON limit. The JSON ID is the canonical decimal request ID string. Notifications use ID zero and omit the JSON ID.

A tile starts with the 44-byte complete view key, a tile ID, level of detail, three zero bytes, record count and label-pool length. Each 32-byte record contains explicit kind, flags, layer and object tags, three zero bytes, object ID, four DBU coordinates and an auxiliary value. Labels reference length-prefixed UTF-8 pool entries. Density uses finite nonnegative IEEE 754 binary32, excluding negative zero. Aggregate records have zero object kind and ID. Decoders reject unknown tags, invalid reserved bits, inconsistent lengths and trailing data.

The frame decoder checks advertised lengths before retaining payload and exposes prefix consumption for bounded stream processing. Tile decoding keeps labels in a shared pool. These fixed layouts are application protocol choices, not a general compression or serialization algorithm. JSON uses the workspace's maintained `serde_json` dependency, whose MIT or Apache-2.0 license is accepted by the dependency policy. A schema-based binary format would be reconsidered if versioning needs exceed this fixed layout; it would need equally explicit size bounds and canonical output.
