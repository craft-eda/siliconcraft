# sc-view

## Purpose

Layer 2. Owns the bounded wire types for session views and workstation requests.

## Invariants

- No transport, database access, query algorithms, registry implementation or UI.
- Session IDs use exactly 32 lowercase hexadecimal characters.
- Object IDs are scoped by a complete view key. Key ordering is structural, never freshness.
- Wire structs reject unknown fields; request validation reports typed `InvalidParams` errors.
- JSON command payloads are validated by the registry downstream.
- Missing configuration policy values produce one explicit note. Query limits are required.
