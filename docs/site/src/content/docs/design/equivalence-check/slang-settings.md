---
title: Slang settings
description: The settings the frontend gives slang, and the slang driver flag for each, so that the equivalence check elaborates the same design.
---

## Decision

The equivalence check and the frontend must elaborate with the same slang settings, or they disagree for reasons that are not bugs. They share one definition: the request bundle. The fixed settings are members of the bundle that `sc_frontend::exchange::bundle` writes from Rust constants (`SLANG_SETTINGS`, `SLANG_LIMITS`), and `workers/slang/src/main.cpp` has no setting of its own. The synthesis frontend runs the pinned worker `sc-slang-worker` on a bundle and reads its exchange; the equivalence check runs the same worker on the exact bytes of the bundle of the checked run with `--ast-json` and reads slang's own AST JSON, which the slang serializer writes without any code of the exchange.

This page is normative. It states each setting with the driver flag that gives the same effect, so that a run of the pinned slang driver (`slang`, version 12.1, commit `42710c788ce76cd08ce2080773e0b8286c428a05`, built by `nix/slang.json`) with every row below and with no other flag that changes the elaborated design elaborates the same design [@slang-docs]. The flags were checked against `slang --help` of the pinned build and against `source/driver/Driver.cpp` of the same release.

The worker builds the slang option bags (`workers/slang/src/main.cpp`) from a request (`workers/slang/src/request.cpp`). Each row states what the worker sets; the last column is the driver flag that gives the same effect.

Four limits have no driver flag and need none, because the driver leaves them at the value the worker uses; they are marked "driver default".

## Settings that are always applied

| Setting | Worker | Effect | Driver flag |
| --- | --- | --- | --- |
| `language_version` | `1800-2023` in the preprocessor, lexer, parser and compilation options | IEEE 1800-2023 | `--std 1800-2023` |
| `ignore_unknown_modules` | `true`: `CompilationFlags::IgnoreUnknownModules` | An instance of a module that is not defined is a library cell, not an error | `--ignore-unknown-modules` |
| Top-level interface ports | `CompilationFlags::AllowTopLevelIfacePorts`, the default flag of `CompilationOptions`, which the worker keeps | A top module may have interface ports. The driver clears the flag unless it is asked | `--allow-toplevel-iface-ports` |
| `analysis` | `false`; the worker refuses `true` and never runs an analysis | Off | `--disable-analysis` |
| `translate_off_formats` | The six formats below, each `<common>,<start>,<end>` | Which comments `translate_off` honours | the six flags below |
| `synthesis_macro` | `SYNTHESIS=1` | The predefine of `synthesis_define` | `-D SYNTHESIS=1` |
| `default_timescale` | `1ns/1ns`: `CompilationOptions::defaultTimeScale` | The time scale of a design element that has none. Time has no meaning for synthesis; the value only meets the rule of IEEE 1800-2023 that all design elements have a time scale once one has, so slang does not report `MissingTimeScale`. No knob changes it | `--timescale 1ns/1ns` |

The members `language_version`, `ignore_unknown_modules`, `translate_off_formats`, `synthesis_macro`, `default_timescale` and `analysis` are in the bundle member `settings`.

## Settings of the request

The request member `options` carries these values; the frontend knobs are `frontend.compat`, `frontend.allow_use_before_declare`, `frontend.translate_off` and `frontend.synthesis_define`. The equivalence check uses the value the checked run recorded.

| Request member | Value | Effect | Driver flag |
| --- | --- | --- | --- |
| `compat` | `default` | Nothing | none needed |
| `compat` | `vcs` | The twelve compilation flags of `CompatSettings` for `vcs`, its diagnostic severities, a trailing space after a macro continuation, the include directories searched first | `--compat vcs` |
| `allow_use_before_declare` | `true` | `CompilationFlags::AllowUseBeforeDeclare`: a name may be used before its declaration | `--allow-use-before-declare` |
| `allow_use_before_declare` | `false` | Nothing | none needed |
| `translate_off` | `true` | The formats of `translate_off_formats` (the six below) | the six flags below |
| `translate_off` | `false` | Nothing | none of the six flags |
| `synthesis_define` | `true` | The macro of `synthesis_macro`, `SYNTHESIS=1`, is predefined, unless the request defines `SYNTHESIS`, whose value then wins | `-D SYNTHESIS=1`, left out when a define of the request has the name `SYNTHESIS` |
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

- The worker reads sources and headers from the request under logical paths and denies itself every file access (Landlock on Linux, seccomp where the kernel has no Landlock, `sandbox_init` on macOS). The driver reads files from disk; the equivalence side passes the same files.
- The worker lets `` `include `` resolve only inside the bundle. An include that leaves the bundle is a worker error, so the frontend refuses such a design before the check.
- The driver registers the `slang` comment directives `lint_off`, `lint_on`, `lint_save` and `lint_restore`. They change which warnings are shown, not the design.
- **Diagnostic severities in the default compat mode.** The driver always applies `CompatSettings::configureDiagnostics` (`Driver.cpp`), and in the default mode it makes 41 diagnostics errors that slang reports as warnings. The worker applies that function only with `compat = vcs` (`collectDiags` in `emit.cpp`), where both agree; in the default mode it keeps slang's table. In every mode the worker makes `Redefinition`, `RedefinitionDifferentType` and `RangeSelectReversed` errors; the driver makes them errors in the default mode only, so with `compat = vcs` it accepts with a warning a design that the worker refuses. So for a design with `compat = default` the driver refuses designs that the worker accepts with a warning, whenever one of the diagnostics below is raised. A run of the plain driver, such as the control of `cargo xtask frontend check`, restores the worker's behaviour with `-Wno-error=<option>` for each option below (the driver option names of slang 12.1, `scripts/diagnostics.txt`); with `compat = vcs` it passes none of them. The flags are for a driver run only: the worker has no such setting and takes slang's table. `redefinition`, `redefinition-different-type` and `range-select-reversed` need no flag, because both sides give an error in the default mode.

  | Driver options |
  | --- |
  | `bad-procedural-force`, `nonstandard-bare-assoc-pattern`, `cannot-index-scalar`, `clockvar-target-assign`, `string-int-concat`, `cross-ident-in-binsof`, `literal-leading-underscore`, `dpi-pure-task`, `duplicate-definition`, `dynamic-non-procedural`, `foreach-call-expr`, `format-empty-arg`, `format-too-many-args`, `implicit-port-type-mismatch`, `index-oob`, `initializer-required`, `member-impl-not-found`, `misplaced-trailing-separator`, `mixed-var-assigns`, `multiple-always-assigns`, `multiple-cont-assigns`, `nonstandard-constraint-block`, `nonstandard-hierarchical-cross`, `nonstandard-inside`, `nonstandard-string-concat`, `package-import-in-class`, `undefined-param-override`, `qualifiers-on-out-of-block`, `range-oob`, `range-width-oob`, `ref-arg-automatic`, `ref-arg-in-fork-join`, `nested-solve-before`, `specify-condition-expr`, `split-distweight-op`, `string-in-constraint`, `unknown-sys-name`, `virtual-arg-name-mismatch` |

  A design that raises one of these is accepted by the worker with a warning, so a driver error from one of them is not a refusal reason of the frontend.
- The `--ast-json` mode writes the same JSON as `--ast-json <file> --ast-json-source-info --ast-json-detailed-types` of the driver, with the object addresses renumbered. The serializer writes an address in two places: the number of the member `addr`, and the leading number of a string `<address> <name>`, which is the value of a member written by `writeLink` (`symbol`, `member`, `package`, `internalSymbol`, `target`, `subroutine`, `primitiveType`, `pathSource`, `pathDest`, `modport`, `loopVariable`, `instance`, `import`, `ifaceInstance`, `genericClass`, `formal`, `firstProduction`, `field`, `definition`, `defaultNetType`, `coverpoint`, `checker`, `body`, `block`, `baseGroup`) or of a printed type (`type`, `baseType`, `elementType`, `indexType`, `returnType`, `targetType`, `netType`; `ASTSerializer.cpp` of the pin). The addresses change from run to run. The worker reads the JSON as tokens and replaces exactly those numbers by their number in the order of first appearance (1, 2, ...), so the links stay and the output is the same on every run. Every other number and string, a constant or a name or a string parameter of the design whatever it looks like, passes through unchanged. A type name with parameters (`C#(...)`, a class specialization) may hold a further address that the printer writes in the form of a parameter value; the worker then reports an error. The slang serializer writes the type of every symbol and expression in full at each use, which made the JSON of `ibex-small` 48.8 times its sources. The worker writes a type once: a later object that is the value of a type member and has the `addr` of a type written before is cut to its `name`, `kind`, source position (`source_file`, `source_line`, `source_column`) and `addr` (a reference by address, which the reader of `sc-equiv-rtl` resolves as it does a type written again in full; it takes a repeated `addr` only with the same position), `source_file_end` is left out when it is the start file, and the indentation is left out (two thirds of the pretty printed text). Every other member and every line and column stay. Our patch of slang (`nix/slang-interface-arrays.patch`, in the worker and in the driver) makes the serializer write what a name through an interface refers to, because a link to a member of a later instance with the same body names a symbol that the file does not hold: `path` on every `HierarchicalValue` (each element of the path as `symbolKind`, the link `symbol` and the selector `index`, or `first` and `last` for a slice, counted from the lowest index), `dims` on an array of interface ports (the declared ranges), and on the connection of an interface port `ifacePath` (the path of the connected name) and `iface` (the connected instance as the link `instance`, or `range` and `elements` for an array, the lowest index first). An interface port of a top module has no connection in the source: slang makes an instance for it that no scope holds, and the patch writes that instance (`ifaceMade`) beside `iface`. The patch also gives a select against the declared direction a type in a branch that is never evaluated, so that the `?:` or `if` around it is not an `Invalid` node ("Reversed selects" on the [worker processes page](/design/platform/worker-processes/)). The serializer also leaves out two facts, which the worker adds: `isSigned` (`true` or `false`) on every integral type node that has none (the predefined integer types, packed arrays, packed structs and unions, enums and type aliases; `int` and `int unsigned` serialize alike without it; a scalar type has it from slang), and `conversionKind` (slang's `ConversionKind`: `Implicit`, `Propagated`, `StreamingConcat`, `Explicit` or `BitstreamCast`) on every `Conversion` expression. The kinds are read in a second pass over the design, after the output text is written, because the walk that finds the conversions changes what slang has computed; the pass needs the design to be serialized twice. The walk follows the members that slang's own visitor misses (port connections, enum values, the expressions of generate loops and conditions, the fields of struct types); a conversion it does not reach is an error with its source position, and the worker then empties the output file and exits with 3. One gap is known: a struct with a field that has an initial value, when the struct is only the default of a type parameter. The control against the driver removes exactly these two members from the worker's JSON before the comparison (`isSigned` stays on a scalar type). The control against the driver reads both outputs with that reader and compares the canonical dumps, so the references are resolved before the comparison. The definitions of equal names (a nested module of two parents) are ordered by source location, because slang orders them by a hash of pointers. The source information names the files by their logical paths.
- In `--ast-json` mode the worker exits with 3 when slang reports an error (with the severities of the exchange mode) or the worker has an error of its own (an include outside the bundle, an include chain that is too deep). It writes the JSON all the same, each error on standard error, and ends with the count. The exchange mode exits with 0 and sends the errors as diagnostics.
- The worker exits with 0 when slang reports errors and sends them as diagnostics. The driver exits with a failure code. The equivalence check treats any slang error as a refusal.
- The worker writes a note for each option that is on (`CompatModeApplied`, `UseBeforeDeclareAllowed`, `TranslateOffApplied`, `SynthesisDefineApplied`). The driver has none.

## Evidence

- The flags and their meaning are the command line reference of slang v12.1 [@slang-docs]. Each flag was checked against `slang --help` of the pinned build and against `source/driver/Driver.cpp`, `source/driver/CompatSettings.cpp` and `scripts/diagnostics.txt` of the same release [@slang-docs].
- The settings of the worker are those of `workers/slang/src/main.cpp`, `request.cpp` and `emit.cpp`. A test of `xtask` (`slang_settings`) reads these files and fails when a request member, a limit, a translate-off format, a field set on a slang option bag, a compilation flag or a severity setting has no row, when a row names something the worker no longer has, and when the list of `-Wno-error` options differs from a table in the test. That table was copied by hand from `CompatSettings.cpp` and `scripts/diagnostics.txt` of slang 12.1 (commit `42710c788ce76cd08ce2080773e0b8286c428a05`), and the test also fails when `nix/slang.json` pins another commit, until the table is read again.
- The mapping was not measured by running both sides; it is a reading of the two code paths. The equivalence check compares the design that the driver elaborates with the one the frontend lowers, so a wrong row shows as a disagreement on a design, not as a silent pass.
- Size and time of the `--ast-json` output, `cargo xtask equiv measure` (the bundle of the design as the frontend builds it with the default options; the worker and the reader each in a fresh process; wall seconds, so they move with the load average of the host). The gate is at most 20 times the source bytes for `ibex-small`, and worker plus reader under 30 s.

  | design | source bytes | JSON bytes | JSON over source | worker s | worker peak MiB | reader s | reader peak MiB | reader nodes | load average (1 min) |
  | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
  | `ibex-small` | 1022746 | 13630950 | 13.33 | 2.12 | 189 | 0.34 | 119 | 49317 | 42.9 |
  | `cdc-fifo-gray` | 42054 | 246384 | 5.86 | 0.12 | 34 | 0.01 | 40 | 924 | 42.9 |

## Revisit when

- The slang pin changes: the help, `Driver.cpp`, the compat lists and the defaults of `CompilationOptions` are read again, and the rows and the `-Wno-error` list follow.
- The worker sets another option or severity: the row is added in the same commit.
- The equivalence check gains a way to read the elaborated design that does not go through the driver: the driver column then states the effect in that interface.
