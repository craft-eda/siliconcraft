The slang exchange is the file that the slang worker writes: the elaborated design in flat
tables, with a construct record for anything outside the schema. This program reads it with
`sc_frontend::exchange::read`, which never panics on its input and accepts only the canonical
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

The file is at most 4294967295 bytes (`RTL0107`), the largest offset a span can hold.

# Tables

Expressions, statements, variables and subroutines are tables of their module; types,
modules, construct records and files are tables of the exchange. A reference is an index into
a table.

- An operand of an expression and a child of a statement is below the index of its node.
- A callee of an instance is below the index of the module that instantiates it, so modules
  are in post-order of the instance tree and instance cycles cannot be written.
- The element and field types of a type are below its own index.
- A statement or expression that the schema cannot hold is a node `unsupported` that points
  into `constructs`.

# Rules checked after parsing

The rules are checked in this order. The first failure is reported.

| Order | Rule | Code |
|---|---|---|
| 1 | `format` and `version` are the ones above. | `RTL0102` |
| 2 | Every index is inside its table, including the file of every span. | `RTL0104` |
| 3 | Operands, children, callees and element types point backwards. | `RTL0105` |
| 4 | Widths and constants follow the rules below. | `RTL0106` |
| 5 | Every module is a top module or reachable from one. | `RTL0109` |

Width and constant rules:

- A `bits` type has a width from 1 to 16777216.
- The operands and the result of `add`, `sub`, `mul`, `div`, `mod`, `and`, `or`, `xor` and
  `xnor` have one width. The result of `pow` and of the shifts has the width of `a`; the right
  operand of `pow` and of the shifts is self-determined and may have any width.
- The operands of a compare have one width and the result has width 1.
- The two arms of `cond` have the width of the result.
- A constant has a packed type. `value`, `x` and `z` are lower-case hex without leading
  zeros (`"0"` for zero) and need no more bits than the width. `x` and `z` do not overlap, and
  the bits of `value` under them are 0.

# Request

The worker reads a request in the same canonical form: `{"format":"sc-slang-request",
"version":1,"unit","sources":[{"path","text"}],"headers":[{"path","text"}],"include_dirs",
"defines":[{"name","value"}],"top","params":[{"name","value"}],"limits"}`. `unit` is `single`
or `per_file`. `value` of a define is `null` when it has none. The members of `limits` are
the elaboration limits of slang: `max_hierarchy_depth`, `max_generate_steps`,
`max_constexpr_depth`, `max_constexpr_steps` and `max_instance_array`. The worker is started
with `--request bundle.json --out exchange.json`.
