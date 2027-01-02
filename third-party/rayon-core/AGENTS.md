# rayon-core

Pinned third-party source, outside the SiliconCraft workspace. Keep upstream
copyright and the MIT/Apache-2.0 licenses. UPSTREAM.md records provenance and the
complete local delta. Do not apply SiliconCraft's package license or lint table.

- Limit production changes to eager worker sleep condition-variable initialization.
- No new public API, feature or scheduler instrumentation.
- The private constructor regression uses craft-alloc-probe only as a dev-dependency.
- Run it in an isolated test process with the repository target directory.
- Keep original upstream files unless UPSTREAM.md names the change.
