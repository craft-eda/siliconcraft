# sc-view

## Purpose

Layer 2. Owns bounded wire types, local byte relay and process transport for session views and workstation requests.

## Invariants

- No database access, query algorithms, registry implementation or UI.
- Remote transport uses literal local argv. The SSH remote command quotes every word for the remote POSIX shell.
- Relay storage is fixed; socket EOF never waits for a blocked input reader.
- Session IDs use exactly 32 lowercase hexadecimal characters.
- Object IDs are scoped by a complete view key. Key ordering is structural, never freshness.
- Wire structs reject unknown fields; request validation reports typed `InvalidParams` errors.
- JSON command payloads are validated by the registry downstream.
- Missing configuration policy values produce one explicit note. Query limits are required.
