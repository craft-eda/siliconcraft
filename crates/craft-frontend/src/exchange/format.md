The slang exchange is the file that the slang worker writes: the elaborated design in flat
tables, with a construct record for anything outside the schema. This program reads it with
`craft_frontend::exchange::read`, which never panics on its input and accepts only the canonical
form. The format name is `sc-slang-exchange` and the version is 1.

# Canonical JSON

The writer and the reader use one byte form. The reader parses the file, writes the value
again and rejects the file when the bytes differ (`RTL0103`, with the offset of the first
difference). The form is:

- No whitespace anywhere.
- Object members in the order of the tables below. Every member is present; an absent
  optional value is `null`.
- Integers in decimal with no leading zeros and no plus sign. A minus sign only for a negative
  signed value (`i32` and `i64` fields). No fraction or exponent.
- Strings in UTF-8. `"` and `\` are written `\"` and `\\`, and the controls are written `\b`,
  `\f`, `\n`, `\r` and `\t`. Any other byte below 0x20 is written `\u00xx` with lower-case hex.
  Everything else, including `/` and non-ASCII text, is written as is.
- An enum with data is an object whose first member is the tag `k`; a plain enum is a
  snake case string.

The file is at most 4294967296 bytes, 4 GiB (`RTL0107`). The value is proposed: the power of
two at or above 16 times the largest exchange of the corpus (135029062 bytes, `epfl-hyp`), and
`cargo xtask frontend corpus` fails when the limit holds less than 16 times its largest
exchange. The runner takes the size of the file before it reads it, so a larger file is never
read. Reading holds the input, the parsed tables and one re-serialisation for the canonical
check, so peak memory is about three times the input: about 12 GiB for an exchange at the
limit.

Until the first release, version 1 is the exchange of the pinned worker; members change with
`worker-<n>`. A reader looks at `format` and `version` first and ignores every other member, so a file of
another version gives `RTL0102` whatever else it holds. A missing required member, an unknown
member and a duplicate member are `RTL0101`. A missing optional member is `RTL0103`.

# Tables

Expressions, statements, variables and subroutines are tables of their module; types,
modules, construct records and files are tables of the exchange. A reference is an index into
a table.

- An operand of an expression and a child of a statement is below the index of its node.
- A callee of an instance is below the index of the module that instantiates it, so modules
  are in post-order of the instance tree and instance cycles cannot be written.
- A module that the RTL instantiates and does not define has no table entry. Its instance
  names the cell in `library_cell` and the pin of each connection in `conn_names`, because the
  worker does not know the pins of the cell. The worker writes `conn_names` only for connections
  by name, and reports a positional connection to an undefined module as an error, so an empty
  name never arrives (`RTL0127`). Lowering takes the ports from the loaded library.
- A `bits` type has `packed`, the declared packed dimensions of the type, outermost first, each
  as `[left, right]` (`logic [7:0]` is `[[7, 0]]`, `logic [0:7]` is `[[0, 7]]`, `logic
  [3:0][7:0]` is `[[3, 0], [7, 0]]`). A type with no declared range, such as a scalar or `int`,
  has none. The worker writes it for every `bits` type; lowering uses it only to name the bits
  of registers, latches and clock gates by their declared index, and uses it only when the
  sizes of the dimensions multiply to the width. An unpacked array dimension keeps its bounds
  in `left` and `right` of the `array` type.
- An unpacked struct has at least one field (`RTL0124`), so every aggregate holds bits and the
  number of leaves of a variable is at most its number of bits.
- A variable of a net kind (`wire`, `tri`, `uwire`) with an `init` is a net declaration assignment
  (IEEE 1800-2023 10.3.1): a continuous driver of the whole net, like `assign`. For any other kind,
  `init` is the value of the variable before any write.
- The element and field types of a type are below its own index.
- A statement or expression that the schema cannot hold is a node `unsupported` that points
  into `constructs`.
- Interfaces have no table. An interface instance is part of the module that declares it: its
  variables and nets are variables of that module, named `<instance>.<signal>`
  (`<instance>[<i>].<signal>` for an element of an array), its continuous assignments and
  procedures are the module's, and each port of the interface (`clk`) is a continuous
  assignment between its connection and the variable of the port (IEEE 1800-2023 25.3, page
  781, and 25.4, page 785). An interface port is replaced, in the ports of the module and in
  the connections of every instance, by one port for each signal of its modport, in the order of
  the modport, named `<port>.<signal>` (`<port>[<i>].<signal>` for an element of an array port,
  the elements of the connection going to the elements of the port by position, 23.3.3.5, page
  748: the left element of the connection to the left element of the port) and with the
  direction of the modport (25.5, page 786). An element of an array is named by its declared
  index, whatever the direction of the range, for the instances of interface arrays and of
  module arrays (`u[0]`) alike. The names are escaped like the names of variables, also for
  the ordinary ports, so a port named `p.v` and the signal `v` of the interface port `p` are
  two names. An instance connects each of them
  to the variable of its own module that stands for the signal, so a name through an interface
  port or instance is a `ref` to that variable and no hierarchical name is sent. The interface
  that is connected, with its parameter values and its modport, is part of the shape of a
  module, so two instances with interfaces of different parameters are two modules. A signal
  that a modport lists but a variable cannot hold is a record of its own (`modport expression`,
  `interface inout`, `ref port`, `interface task or function`, the last for a call that reaches a function of an interface) and is left out of the ports on both sides.

# Rules checked after parsing

The rules are checked in this order. The first failure is reported. Every pass is linear in
the size of the exchange and none recurses on depth.

| Order | Rule | Code |
|---|---|---|
| 1 | `format` and `version` are the ones above. | `RTL0102` |
| 2 | Every index is inside its table, including the file of every span. | `RTL0104` |
| 3 | Operands, children, callees and element types point backwards. | `RTL0105` |
| 4 | Every expression and statement has at most one parent. | `RTL0111` |
| 5 | Every span starts at or before its end. | `RTL0119` |
| 6 | A `bits` type has a width from 1 to 16777216, a struct type has at least one field, and the `init` of a field is well formed and fits the field. | `RTL0112`, `RTL0124`, `RTL0132` |
| 7 | Expressions follow the rules below, in table order of the module; then the instances. | `RTL0106`, `RTL0113` to `RTL0118`, `RTL0120` to `RTL0123`, `RTL0134`, `RTL0135` |
| 8 | Statements follow the rules below. | `RTL0128` to `RTL0130`, `RTL0133` |
| 9 | Every module is a top module or reachable from one. | `RTL0109` |

Rule 4 makes every module body a forest: a parent is any expression, statement, variable
initialiser, assignment, event, instance connection, procedure body or subroutine body that
holds the index. A worker writes a fresh node for each use. Without this rule a short table
could stand for a tree of exponential size.

Rule 7 holds these rules per node. The constant mask rules are part of rule 7 and are reached
only when no earlier rule has failed.

| Node | Rule | Code |
|---|---|---|
| `const` | A packed type. `value`, `x` and `z` are lower-case hex without leading zeros (`"0"` for zero) and need no more bits than the width. `x` and `z` do not overlap, and the bits of `value` under them are 0. | `RTL0106` |
| `unary` | `plus`, `neg` and `not`: operand and result have one width. Reductions and `lnot`: the result has width 1. Operands are packed. | `RTL0106` |
| `binary` | `add`, `sub`, `mul`, `div`, `mod`, `and`, `or`, `xor`, `xnor`: both operands and the result have one width. `pow` and the shifts: the result has the width of `a`; the right operand is self-determined and may have any width. Compares: the operands have one width and the result has width 1. `land`, `lor`, `limp`, `leqv`: the result has width 1. | `RTL0106` |
| `cond` | The two arms have the width of the result. | `RTL0106` |
| `inside` | The result has width 1. | `RTL0106` |
| `concat` | The items are packed and their widths add up to the width of the result. | `RTL0117` |
| `repl` | `count` times the width of `a` is the width of the result. | `RTL0117` |
| `range` | A packed base: the base and result are packed, and `|msb - lsb| + 1` times `elem` is the width of the result (`RTL0116`). An unpacked array base, a slice (IEEE 1800-2023 7.4.5, page 156): the result is an array type of the element type of the base, with `left` equal to `msb`, `right` equal to `lsb` and so `|msb - lsb| + 1` elements (`RTL0134`). The geometry of the dimension (bounds and element storage) is read from the array type of the base, not from `left`, `right` and `elem`, as for `index`. | `RTL0116`, `RTL0134` |
| `part` | The base and result are packed, `width` is at least 1, and `width` times `elem` is the width of the result. | `RTL0116` |
| `member` | The base and result are packed. `width` is at least 1, `lo + width` does not overflow and is at most the width of the base, and `width` is the width of the result. | `RTL0115` |
| `reorder` | The operand `a` and the result are packed and have one width (`RTL0106`), and `block` is at least 1 (`RTL0135`). The result is `a` cut into blocks of `block` bits from the right, the left-most block keeping the bits that remain, with the blocks written in reverse order and the bits of each in order (IEEE 1800-2023 11.4.14.2, page 292). A block of the width or more changes nothing, and the worker does not send it. | `RTL0106`, `RTL0135` |
| `conv` | The operand and result are packed. `kind` `resize` (size casts, implicit extension and truncation): the result width differs from the operand width; a conversion that keeps the width is written `keep`. `kind` `keep` (sign casts, changes of signedness or of state): the result has the width of the operand. A `resize` to a larger width extends by the sign of the type of its operand `a` and never by the sign of the result (the rule of an assignment, a port and a cast, IEEE 1800-2023 11.8.3, page 303, and 6.24.1). An operand of an expression is extended by the sign of the expression (11.8.2, page 303); when its own sign differs, the worker writes a `keep` to the sign of the expression below the `resize`. | `RTL0106` |
| `index` | A packed base gives a result of width `elem`. An unpacked array base gives a result whose type is the element type of the array; its element geometry (bounds and element storage) is read from the array type, not from `left`, `right` and `elem`. Any other base is an error. | `RTL0120` |
| `field` | The base has an unpacked struct type, `index` is below its field count, and the result type is the declared type of the field. | `RTL0114` |
| `call` | The argument count is the subroutine's argument count, and each argument that is packed has the width of its formal. | `RTL0118` |
| `sys` | The name is `$signed`, `$unsigned`, `$countones`, `$onehot` or `$onehot0` (`RTL0122`), and there is exactly one argument (`RTL0118`). | `RTL0118`, `RTL0122` |
| `inside` item | A single value is written as two equal nodes, `lo` and `hi`: two separate subtrees with equal content, never one index twice (rule 4). A range has different bounds. A bound written `$` is `null`: the lowest (`lo`) or highest (`hi`) value of the type of the tested value, which every value satisfies (IEEE 1800-2023 11.4.13, page 289). | `RTL0111` |
| `var` | A variable that is not of kind `local` has a name that no other such variable of the module has (`RTL0131`). A variable of kind `local` has `init` null; its initial value is the `init` of its `local` statement. | `RTL0121`, `RTL0131` |
| `inst` | Exactly one of `module` and `library_cell` is set (`RTL0123`). An instance of a module has no `conn_names`, and its number of connections is the number of ports of the callee (`RTL0113`, `RTL0125`). An instance of a library cell has one `conn_names` entry per connection (`RTL0125`), every entry is a pin name and not empty (`RTL0127`), and the cell is not the name of a module of the exchange (`RTL0126`). | `RTL0113`, `RTL0123`, `RTL0125` to `RTL0127` |

# Statements

Rule 8 holds these rules for the statements of every procedure body and subroutine body. The
walk is explicit and linear.

- A `break` or `continue` is inside a loop of its own body, and a `return` is inside a
  subroutine (`RTL0128`).
- An item of a `case` of kind `inside` is never an `inside` expression (`RTL0129`). A range
  item such as `[4:7]` is in `ranges` of the item, with the bounds of an `inside` item: `lo`
  and `hi` are expressions, or `null` for `$` (IEEE 1800-2023 11.4.13, page 289, and 12.5.4,
  page 324). A single value is in `matches` and not in `ranges`; the item matches when one of
  its `matches` or `ranges` does. Only a `case` of kind `inside` has `ranges` (`RTL0133`). A
  tolerance range `[a +/- b]` or `[a +%- b]` is the construct record `tolerance range in
  inside` and a node `unsupported` in place of the statement. Single values and values with `x`
  or `z` bits are items as they are.
- A variable of kind `local` that an expression uses is declared (`RTL0130`). The exchange holds
  one `local` statement for each declaration of a local variable of a procedure or subroutine,
  in the scope of the declaration: the statement of a block is a declaration for the rest of the
  block, one in the `init` of a `for` loop for the loop, and the arguments, the result and the
  `foreach` variables are declared by their subroutine or loop. A variable that a `local`
  statement declares starts afresh each time the statement runs, which is how a call gets new
  variables.
- Variables of a subroutine are static unless the subroutine or the variable is declared
  `automatic` (IEEE 1800-2023 13.3.1, page 339, and 13.4.2, page 344). A static variable
  without an initial value is sent like an automatic one, kind `local`, and is listed in
  `statics` of its subroutine, ascending: it keeps its value from one call to the next
  (13.3.2), so the lowering refuses a read of it before the call writes it (`RTL0258`). A
  static variable with an initial value is the construct record `static`, an error, because
  the value is set once and not at each call. slang gives the result of a function an
  automatic lifetime; the worker lists it when the subroutine is static.
- A variable declared in a block of a procedure is static unless it is declared `automatic`
  (IEEE 1800-2023 6.21), so it keeps its value from one run of the procedure to the next. The
  worker sends a static block variable as a variable of the module, kind `variable`, so that
  lowering gives it the register or latch semantics of any variable the procedure writes. Its
  name is the path of its blocks and its own name, joined by dots. An iteration of a loop
  generate is `g[3]`, and a backslash, a dot or a bracket inside an identifier is escaped with
  a backslash, so two paths never give one name (`blk.c` is the variable `c` of the block `blk`,
  `blk\.c` is the escaped identifier `\blk.c `). A block without a name is
  `$b<file>_<offset>`, with the index of its file and the byte offset of the block, so the name
  is unique and does not depend on the order of the files. The `init` is its initial value, and
  its declaration is an `empty` statement. Only an automatic variable is `local`.
- An assignment, `++` or `--` is an `assign` only as a statement, or as an initialiser or a
  step of a `for` loop. Where its value is used (`y = x++;`, `z = (w = a) + 1;`) the worker
  writes the construct record `increment or assignment used as a value`.
- A field of an unpacked struct type has `init`, the initial assignment of the member in the
  declaration (IEEE 1800-2023 7.2.2, page 148), or `null`. It is `{"value","x","z"}`: the bits of
  the value over the storage of the field type, hex without leading zeros as in a `const` node,
  the first leaf of an aggregate field (the left element of an array, the first field of a
  struct) in the lowest bits. The masks are disjoint, the value bits under them are 0, and no
  string is longer than the storage (`RTL0132`). A field of a struct type has `init` only when
  the declaration assigns the whole field; the members of the inner type keep their own. An
  assignment that slang cannot evaluate is the construct record `struct field initial value`,
  and the type is not sent, because a type that drops the value would change the meaning.
- A variable of a struct type whose members have initial assignments, or of an array of such a
  type, with no initial value of its own, has the default value of the type as its `init`: a
  `pattern` of `const` nodes, with the member values and the values of Table 6-7 for the other
  members (IEEE 1800-2023 7.2.2, page 148). An initial value of the variable replaces it. A
  net and an input port get none. A static variable of a subroutine (not an argument) whose
  type has such members is the construct record `static`; the result and an output argument
  of such a type are the record `struct field initial value`.
- A port with no internal symbol (an explicit port `.p()`) and a port that joins several
  internal ports (`.p({a, b})`) are construct records. The port is left out of the ports of
  the module and of the connections of every instance, so the two sides agree.
- A streaming concatenation of packed operands (IEEE 1800-2023 11.4.14, pages 290 to 293) is a
  `concat` of the operands, the first one in the most significant bits, and, for `<<` with a
  slice size below its width, a `reorder` of that `concat`; a nested stream is an operand with
  its own `reorder`. As the source of an assignment or the operand of a cast it is widened with
  a constant of zero bits on the right (a `concat`) to the width of its target and converted to
  the type of the target. As the target of an assignment it is the `concat` of the runs of
  operand bits in the order of the stream that is unpacked (each run the operand itself or a
  `member` of it), and the right side is the source, or a `member` of the source that keeps its
  most significant bits when the source is wider than the stream (11.4.14.3). The type of such
  an assignment has the width of the stream. A stream connected to an output port or passed as
  an output argument is the same target, with the port or argument as the source, and must be
  as wide as the port (`stream target narrower than its source` otherwise). An operand of a
  target that is a part select with a computed start and is cut by the slice size is one `part`
  per run, with the start moved (`stream operand cut inside a part select` for a form that is
  not). A `with` clause (`stream with clause`), and an
  operand, source or target that is an unpacked array, structure or union (`stream of an
  unpacked value`) are construct records, and so is a value of a type outside the schema.
- A replication with the count 0 inside a concatenation has the size 0 and is left out of the
  items (IEEE Std 1800-2023 11.4.12.1, page 287).
- A pattern `'{...}` of a packed structure or array is a `concat` of its elements, the first
  one in the most significant bits; a pattern of an unpacked type is a `pattern`. A parameter or
  localparam of an unpacked array or struct type (IEEE Std 1800-2023 6.20.2, page 127) is sent
  as a `pattern` of `const` nodes, one per element or field and nested for an aggregate, at each
  use that slang does not fold (a read with a computed index, or the whole table). A read with
  a constant index is folded by slang and is a `const`.
- A name that one scope declares twice is slang's error `Redefinition` (or
  `RedefinitionDifferentType`), whatever severity slang gives it. The second declaration is
  sent as `<name>$redefined<k>`, with the smallest `k` that is free, so no two variables
  share a name and the exchange still reads.
- A select written against the declared direction (`x[0:3]` on `logic [3:0] x`) is slang's
  error `RangeSelectReversed`, whatever severity slang gives it. In a branch that is never
  evaluated (`W > 0 ? x[W-1:0] : a` with `W = 0`) it is no error: the `range` node is sent with
  its bounds in the declared direction, and nothing reads it.
- A subroutine is sent when a call reaches it. A declaration that nothing calls is not sent and
  has no record. A DPI import or export is the exception: it has a construct record whether
  or not anything calls it.
- A construct record names a row that is not supported, in the context and under the name of
  the construct table; a record of a supported row is a bug of the worker.

# Diagnostics

The `diags` table holds the diagnostics of slang in the order of their place. The worker adds
errors of its own, each with a name that is not a slang name: `IncludeOutsideBundle` (an
`include` of an absolute path or of a path that leaves the bundle), `IncludeChainTooDeep` (an
`include` beyond the 8 re-parses), `WildcardToUndefinedModule`
and `PositionalConnectionToUndefinedModule` (a connection to an undefined module that has no
pin name), `ParameterOnLibraryCell` (a parameter override on an undefined module),
`HierarchicalReference` (a read or write by a hierarchical name into another instance, up or down, in
logic that is not ignored; a path inside the module is a local name; the message names the path, with `^.` for each step up; a name
through an interface port or instance to a signal of the interface is that signal's variable, and one to anything else is the construct record `hierarchical name`),
`InterfacePortNoModport` (an interface port that names no modport, in its declaration or in the connection, so its signals have no direction), `GenericInterfacePort` (a port declared with the keyword `interface`),
`InterfacePortAlias` (one interface port that reaches the same signal of an interface instance twice), `InterfaceOfInterface` (an interface that has an interface port), `InterfaceInInterface` (an interface instance inside an interface)
`UnsupportedByWorker` (a node that has no form in the exchange and no row)
and `InvalidWithoutError` (a statement or expression that slang marks invalid while the exchange holds no other error; the span is the
innermost invalid statement or expression). When slang stops at its error limit, or because the
hierarchy cannot be elaborated, the last diagnostic is `ErrorLimitReached` or
`ElaborationStopped`, with no span: the list is incomplete.

The worker adds three warnings of its own. `UnknownCondition`: the condition of an `if` statement or of a
generate `if` is a constant with no known 1 bit and an x or z bit, or a condition that is not decided has a
constant part with x or z bits that reaches it (the part or the expression, its value and the kind of `if`
are in the message, the span is the condition); a generate `if` holds only the branch that is taken (the `else` branch for
an unknown condition, IEEE 1800-2023 27.5); a procedural `if` holds both branches and the lowering
decides (12.4). `UnknownCaseSelector`: the selector of a plain `case` is a constant with x or z bits (IEEE 1800-2023 12.5).
`UnknownToTwoState`: a constant with x or z bits is converted to
a two-state type (a parameter, variable or assignment target, a cast, a port connection, an argument, a
returned value or the initial value of a local variable) and its unknown bits are 0 (IEEE 1800-2023 6.11.2).

# Request

The worker reads a request in the same canonical form: `{"format":"sc-slang-request",
"version":2,"unit","sources":[{"path","text"}],"headers":[{"path","text"}],"include_dirs",
"defines":[{"name","value"}],"top","params":[{"name","value"}],"limits","options"}`. `unit` is `single`
or `per_file`. `value` of a define is `null` when it has none. The worker is started with
`--request bundle.json --out exchange.json --sandbox-report sandbox.txt`.

The worker never reads the file system for RTL, and cannot: after it has read the request and
opened its output and the report it denies itself every file access (Landlock on Linux, a
seccomp filter where the kernel has no Landlock, `sandbox_init` on macOS), writes the mechanism
it used (`landlock`, `seccomp` or `macos`, one line) to the report, and exits with code 4 and
no exchange when the system allows none. `--sandbox seccomp` makes it take seccomp also where
the kernel has Landlock (the tests of that path). An `include` is found in the request: the path
is resolved against the directory of the including file and against each include directory, as
slang does. slang does not normalise a spelling, so a spelling that names a file of the request
only after normalisation (`../inc/x.svh` from `inc/y.svh`) is registered under that spelling
when slang misses it, and the sources are parsed again. That is one parse per level of nested
includes, at most 8 times; an include that still names a file of the request after that is
`IncludeChainTooDeep`. A chain that includes itself ends at the include depth limit of slang.
An include that stays a miss is slang's error (`CouldNotOpenIncludeFile`). When the path is
absolute, or leaves the bundle through `..`, only `IncludeOutsideBundle` is written, so the
text of the open error cannot tell whether the host has the file. The language version is
IEEE 1800-2023.

The members of `limits` are the elaboration limits of slang that change what elaborates or
what the exchange holds. Their values are the defaults of `CompilationOptions` in slang 12.1
(`include/slang/ast/Compilation.h`, lines 163 to 213 of slang v12.1); the worker pin must give
the same values.

| Member | slang option | Value |
|---|---|---|
| `max_hierarchy_depth` | `maxInstanceDepth` | 128 |
| `max_checker_instance_depth` | `maxCheckerInstanceDepth` | 64 |
| `max_generate_steps` | `maxGenerateSteps` | 131072 |
| `max_constexpr_depth` | `maxConstexprDepth` | 128 |
| `max_constexpr_steps` | `maxConstexprSteps` | 1000000 |
| `max_constant_size` | `maxConstantSize` | 8388608 |
| `max_defparam_steps` | `maxDefParamSteps` | 128 |
| `max_defparam_blocks` | `maxDefParamBlocks` | 4294967295 |
| `max_instance_array` | `maxInstanceArray` | 65535 |
| `max_enum_values` | `maxEnumValues` | 65535 |
| `max_recursive_class_specialization` | `maxRecursiveClassSpecialization` | 8 |
| `error_limit` | `errorLimit` | 64 |

The members of `options` are the slang options that change what is read. All are required.
`compat` and `allow_use_before_declare` are off in the default request;
`translate_off` and `synthesis_define` are on, because a synthesis read does both. The six
formats are `pragma`, `synopsys`, `synthesis` or `xilinx` as the common word with the words
`translate_off` and `translate_on` (and `pragma` and `synopsys` also with `synthesis_off` and
`synthesis_on`), as slang takes them: all text between the start comment and the end comment is
skipped as if it had been commented out (slang command-line reference, `--translate-off-format`). A define of the request named `SYNTHESIS`
wins over the implicit one.

| Member | Value | slang option |
|---|---|---|
| `compat` | `default` or `vcs` | `--compat`: `vcs` sets the compilation flags and diagnostic severities of `CompatSettings` for `vcs`, the trailing space of a macro continuation and the search of the include directories before the directory of the including file |
| `allow_use_before_declare` | boolean | `--allow-use-before-declare` |
| `translate_off` | boolean, on in the default request | `--translate-off-format`, with the six formats that `read_slang` gives by default |
| `synthesis_define` | boolean, on in the default request | `--define-macro SYNTHESIS=1`, as `read_slang` does |

Each option that is on adds one note to `diags`, without a span, named `CompatModeApplied`,
`UseBeforeDeclareAllowed` (not written when `compat` is `vcs`, which sets the same flag),
`TranslateOffApplied` (it counts the regions skipped) and
`SynthesisDefineApplied` (it lists the defines in effect). A value that the worker cannot read is an invalid request (exit 2).
