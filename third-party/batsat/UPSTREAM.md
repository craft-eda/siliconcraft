# Pinned batsat source

This directory is batsat 0.6.0 from the crates.io release archive:
<https://crates.io/api/v1/crates/batsat/0.6.0/download>.

- Archive SHA256: `ec82b6bbce8ea42f5003417b699267860a9f4dd869fc9ba8faceac761d5afed1`.
- Upstream commit: `d3084b531c6f3cfc75aebc97927f6a18db30c491`, path `src/batsat`, as recorded in `.cargo_vcs_info.json`.
- Upstream source: <https://github.com/c-cube/batsat/tree/d3084b531c6f3cfc75aebc97927f6a18db30c491/src/batsat>.
- License: MIT (`Cargo.toml`). The archive carries no license file, so `LICENSE` is the file of the same name at the upstream commit above (MiniSat, RatSat and BatSat copyright lines and the MIT text), added here unchanged.
- The hash identifies the original archive, not this patched tree.

## Local delta

- `src/core.rs` adds the public method `Solver::set_decision_var(v, b)`, which calls the
  private method of the same name that upstream keeps for `new_var`. Nothing else changes:
  no search code, option or default.
- `Cargo.toml` adds a `[lints.rust]` table that allows three lints (`dangerous_implicit_autorefs`,
  `mismatched_lifetime_syntaxes`, `deprecated`) which the pinned compiler raises on the
  unchanged upstream source; a path dependency is not capped like a registry one.
- `LICENSE` is added (see above). `AGENTS.md`, `CLAUDE.md` and this note describe this foreign crate.

The root workspace excludes this directory and patches crates.io batsat to this path, so
`craft-sat` keeps `batsat = "=0.6.0"`. There is no source download patching step.

The copy exists because `sc-check` restricts the decisions of the shared solver to the cones
of the two nodes of a query (Mishchenko et al., ICCAD 2006, section 3.3), which needs the
flag after a variable exists; upstream makes it private (pull request 18 of the upstream
repository, not merged when this copy was made). Replace this directory with the upstream
release when it exports a setter, and delete the patch entry. When a newer batsat is adopted,
copy its archive again, re-apply the one method above, and update the hashes in this note.
