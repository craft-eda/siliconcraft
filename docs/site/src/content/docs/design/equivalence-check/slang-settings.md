---
title: Slang settings
description: The settings the frontend gives slang, and the slang driver flag for each, so that the equivalence check elaborates the same design.
---

## Decision

The equivalence check and the frontend must elaborate with the same slang settings, or they disagree for reasons that are not bugs. This page is normative: the equivalence side drives the pinned slang driver (`slang`, version 12.1, commit `42710c788ce76cd08ce2080773e0b8286c428a05`, built by `nix/slang.nix`) with every row below and with no other flag that changes the elaborated design [@slang-docs]. The flags were checked against `slang --help` of the pinned build and against `source/driver/Driver.cpp` of the same release.

The frontend does not run the slang driver. The worker `sc-slang-worker` builds the slang option bags itself (`workers/slang/src/main.cpp`) from a request (`workers/slang/src/request.cpp`) and sends the elaborated design as an exchange. Each row states what the worker sets; the last column is the driver flag that gives the same effect.

Four limits have no driver flag and need none, because the driver leaves them at the value the worker uses; they are marked "driver default".

## Settings that are always applied

| Setting | Worker | Effect | Driver flag |
| --- | --- | --- | --- |
| Language version | `LanguageVersion::v1800_2023` in the preprocessor, lexer, parser and compilation options | IEEE 1800-2023 | `--std 1800-2023` |
| Unknown modules | `CompilationFlags::IgnoreUnknownModules` | An instance of a module that is not defined is a library cell, not an error | `--ignore-unknown-modules` |
| Top-level interface ports | `CompilationFlags::AllowTopLevelIfacePorts`, the default flag of `CompilationOptions`, which the worker keeps | A top module may have interface ports. The driver clears the flag unless it is asked | `--allow-toplevel-iface-ports` |
| Post-elaboration analysis | The worker never runs it | Off | `--disable-analysis` |

## Settings of the request

The request member `options` carries these values; the frontend knobs are `frontend.compat`, `frontend.allow_use_before_declare`, `frontend.default_timescale`, `frontend.translate_off` and `frontend.synthesis_define`. The equivalence check uses the value the checked run recorded.

| Request member | Value | Effect | Driver flag |
| --- | --- | --- | --- |
| `compat` | `default` | Nothing | none needed |
| `compat` | `vcs` | The twelve compilation flags of `CompatSettings` for `vcs`, its diagnostic severities, a trailing space after a macro continuation, the include directories searched first | `--compat vcs` |
| `allow_use_before_declare` | `true` | `CompilationFlags::AllowUseBeforeDeclare`: a name may be used before its declaration | `--allow-use-before-declare` |
| `allow_use_before_declare` | `false` | Nothing | none needed |
| `default_timescale` | a time scale such as `1ns/1ns` | The time scale of a design element that has none | `--timescale 1ns/1ns` |
| `default_timescale` | `null` | Nothing | none needed |
| `translate_off` | `true` | The six formats below | the six flags below |
| `translate_off` | `false` | Nothing | none of the six flags |
| `synthesis_define` | `true` | The macro `SYNTHESIS` is `1`, unless the request defines `SYNTHESIS`, whose value then wins | `-D SYNTHESIS=1`, left out when a define of the request has the name `SYNTHESIS` |
| `synthesis_define` | `false` | Nothing | none needed |

With `translate_off` on, text between the start and the end comment is skipped as if commented out, and each format is one `--translate-off-format <common>,<start>,<end>`:

| Format | Driver flag |
| --- | --- |
| `pragma,synthesis_off,synthesis_on` | `--translate-off-format pragma,synthesis_off,synthesis_on` |
| `pragma,translate_off,translate_on` | `--translate-off-format pragma,translate_off,translate_on` |
| `synopsys,synthesis_off,synthesis_on` | `--translate-off-format synopsys,synthesis_off,synthesis_on` |
| `synopsys,translate_off,translate_on` | `--translate-off-format synopsys,translate_off,translate_on` |
| `synthesis,translate_off,translate_on` | `--translate-off-format synthesis,translate_off,translate_on` |
| `xilinx,translate_off,translate_on` | `--translate-off-format xilinx,translate_off,translate_on` |

## Settings of the bundle

| Request member | Meaning | Driver flag |
| --- | --- | --- |
| `unit` | `single`: all sources are one compilation unit | `--single-unit` |
| `unit` | `per_file`: each source is its own compilation unit | none needed (the driver default) |
| `sources` | The source files, in order | the files as arguments, in the same order |
| `headers` | Files that an `` `include `` can reach, under their logical paths | the same files, found through `-I` |
| `include_dirs` | The logical include directories, in order | `-I <dir>` for each, in order |
| `defines` | A name with a value or without. Without a value the worker predefines `NAME=`, an empty body | `-D NAME=VALUE`; without a value `-D NAME=`, not `-D NAME`, which defines the macro as `1` |
| `top` | The top module names; empty lets slang choose | `--top <name>` for each |
| `params` | Parameter overrides of the top modules as `NAME=VALUE` | `-G NAME=VALUE` for each |

## Limits

All twelve limits equal the defaults of `CompilationOptions` in slang 12.1. The driver starts from the same defaults and replaces one only when its flag is given, so the equivalence check passes no limit flag and gets the same values.

| Request member | Value | Driver flag |
| --- | --- | --- |
| `max_hierarchy_depth` | 128 | `--max-hierarchy-depth`, or the driver default |
| `max_checker_instance_depth` | 64 | driver default (the driver has no flag) |
| `max_generate_steps` | 131072 | `--max-generate-steps`, or the driver default |
| `max_constexpr_depth` | 128 | `--max-constexpr-depth`, or the driver default |
| `max_constexpr_steps` | 1000000 | `--max-constexpr-steps`, or the driver default |
| `max_constant_size` | 8388608 | `--max-constant-size`, or the driver default |
| `max_defparam_steps` | 128 | driver default (the driver has no flag) |
| `max_defparam_blocks` | 4294967295 | driver default (the driver has no flag) |
| `max_instance_array` | 65535 | `--max-instance-array`, or the driver default |
| `max_enum_values` | 65535 | `--max-enum-values`, or the driver default |
| `max_recursive_class_specialization` | 8 | driver default (the driver has no flag) |
| `error_limit` | 64 | driver default. The driver multiplies `--error-limit` by two, so the check leaves the flag out |

## What the worker does that the driver does not

None of these changes the elaborated design. They are listed so that nobody looks for a flag.

- The worker reads sources and headers from the request under logical paths and denies itself every file access (Landlock). The driver reads files from disk; the equivalence side passes the same files.
- The worker lets `` `include `` resolve only inside the bundle. An include that leaves the bundle is a worker error, so the frontend refuses such a design before the check.
- The driver registers the `slang` comment directives `lint_off`, `lint_on`, `lint_save` and `lint_restore`. They change which warnings are shown, not the design.
- **Diagnostic severities in the default compat mode.** The driver always applies `CompatSettings::configureDiagnostics` (`Driver.cpp`), and in the default mode it makes 41 diagnostics errors that slang reports as warnings. The worker applies that function only with `compat = vcs` (`collectDiags` in `emit.cpp`), where both agree; in the default mode it keeps slang's table, except that `Redefinition` and `RedefinitionDifferentType` are errors in every mode. So for a design with `compat = default` the driver refuses designs that the worker accepts with a warning, whenever one of the diagnostics below is raised. The equivalence check restores the worker's behaviour with `-Wno-error=<option>` for each option below (the driver option names of slang 12.1, `scripts/diagnostics.txt`); with `compat = vcs` it passes none of them. `redefinition` and `redefinition-different-type` need no flag, because both sides give an error.

  | Driver options |
  | --- |
  | `bad-procedural-force`, `nonstandard-bare-assoc-pattern`, `cannot-index-scalar`, `clockvar-target-assign`, `string-int-concat`, `cross-ident-in-binsof`, `literal-leading-underscore`, `dpi-pure-task`, `duplicate-definition`, `dynamic-non-procedural`, `foreach-call-expr`, `format-empty-arg`, `format-too-many-args`, `implicit-port-type-mismatch`, `index-oob`, `initializer-required`, `member-impl-not-found`, `misplaced-trailing-separator`, `mixed-var-assigns`, `multiple-always-assigns`, `multiple-cont-assigns`, `nonstandard-constraint-block`, `nonstandard-hierarchical-cross`, `nonstandard-inside`, `nonstandard-string-concat`, `package-import-in-class`, `undefined-param-override`, `qualifiers-on-out-of-block`, `range-oob`, `range-select-reversed`, `range-width-oob`, `ref-arg-automatic`, `ref-arg-in-fork-join`, `nested-solve-before`, `specify-condition-expr`, `split-distweight-op`, `string-in-constraint`, `unknown-sys-name`, `virtual-arg-name-mismatch` |

  A design that raises one of these is accepted by the worker with a warning, so a driver error from one of them is not a refusal reason of the frontend.
- The worker exits with 0 when slang reports errors and sends them as diagnostics. The driver exits with a failure code. The equivalence check treats any slang error as a refusal.
- The worker writes a note for each option that is on (`CompatModeApplied`, `UseBeforeDeclareAllowed`, `DefaultTimeScaleApplied`, `TranslateOffApplied`, `SynthesisDefineApplied`). The driver has none.

## Evidence

- The flags and their meaning are the command line reference of slang v12.1 [@slang-docs]. Each flag was checked against `slang --help` of the pinned build and against `source/driver/Driver.cpp`, `source/driver/CompatSettings.cpp` and `scripts/diagnostics.txt` of the same release [@slang-docs].
- The settings of the worker are those of `workers/slang/src/main.cpp`, `request.cpp` and `emit.cpp`. A test of `xtask` (`slang_settings`) reads these files and fails when a request member, a limit, a translate-off format, a field set on a slang option bag, a compilation flag or a severity setting has no row, when a row names something the worker no longer has, and when the list of `-Wno-error` options differs from a table in the test. That table was copied by hand from `CompatSettings.cpp` and `scripts/diagnostics.txt` of slang 12.1 (commit `42710c788ce76cd08ce2080773e0b8286c428a05`), and the test also fails when `nix/slang.nix` pins another commit, until the table is read again.
- The mapping was not measured by running both sides; it is a reading of the two code paths. The equivalence check compares the design that the driver elaborates with the one the frontend lowers, so a wrong row shows as a disagreement on a design, not as a silent pass.

## Revisit when

- The slang pin changes: the help, `Driver.cpp`, the compat lists and the defaults of `CompilationOptions` are read again, and the rows and the `-Wno-error` list follow.
- The worker sets another option or severity: the row is added in the same commit.
- The equivalence check gains a way to read the elaborated design that does not go through the driver: the driver column then states the effect in that interface.
