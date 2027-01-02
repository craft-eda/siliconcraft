---
title: Word IR text form
description: The normative grammar and semantics of the Word IR text form (sc.word 1), the exchange between the frontend and the equivalence tool.
---

## Role and version

The text form is the exchange format of the Word IR. `craft_word::print` writes it, `craft_word::parse` reads it. The page is normative: when the page and the reader disagree, the reader is wrong, or the page and the version change together.

A text starts with the header `sc.word 1`. The number is the version of the text form. A reader accepts the versions it knows and refuses every other one (`WRD0204` in the reference reader). Any change to the accepted text or to its meaning (a new op, a new form, a changed rule of an op, a changed name rule) changes this page and raises the version in the same commit. Version 1 is the only version.

A writer produces the canonical form only. The reference reader accepts only the canonical form: any other spacing, a blank line, a leading zero, an upper-case hex digit or a missing final newline is `WRD0201`. A reader written from this page must accept every canonical text. It may accept more only if each extra text has the meaning that this page gives to the canonical text it stands for.

The Word IR has modules, ops and values. A value is one result of an op and is a bit vector of fixed width. There is no 4-state value. A value is an integer or an array of integers (see [Values, widths and signedness](#values-widths-and-signedness)). A module can have `inout` ports and an attach list, the wires of a pad: they pass through the hierarchy and no op reads or drives them (see Wires below). Hierarchy is kept: an `inst` op instantiates another module.

## Lexical rules

A text is UTF-8. A line ends with `\n`, the last line too. The only blanks are single spaces; there are no tabs, no comments and no blank lines. Spaces are placed as the grammar below writes them: none before `,`, `)`, `..`, `<`, `>` and the line end, none after `(`, `..`, `!` and `<`, one space everywhere else, and two spaces of indent for the lines inside a module.

| Token | Form |
|---|---|
| word | `[A-Za-z_][A-Za-z0-9_.]*`. It names a keyword, an op, a predicate or a type. A word may hold a dot (`sc.word`). |
| value | `%` and then `[A-Za-z0-9_.]+`. The canonical writer uses `%0`, `%1`, ... Names are compared as text and have no leading-zero rule: `%0` and `%00` are two different values. |
| region | `#` and then a decimal number. |
| decimal | digits without a leading zero (`0` is one digit), at most `4294967295`. |
| hex constant | `0x` and then lower-case hex digits `[0-9a-f]+` without a leading zero (`0x0` is zero). |
| string | `"`, characters, `"`. A string holds one line. `\"`, `\\` and `\n` stand for a quote, a backslash and a newline; `\xHH` (two lower-case hex digits) stands for a control byte (0x00 to 0x1f except newline, and 0x7f). Every other character, including every non-ASCII UTF-8 character, stands for itself. A raw control byte in a string, and any other escape, is an error. |
| punctuation | `=` `,` `:` `(` `)` `{` `}` `..` `!` `<` `>` |

The string is the only place where a name can hold arbitrary characters (module names, port names, instance names, region names, file names and the names of registers). The name of a register has a syntax of its own inside the decoded string; see [Names of registers](#names-of-registers).

Limits of the reference reader, each `WRD0205` when exceeded: a text of at most 2^32 - 2 bytes (the largest text whose byte offsets, the end included, are below the 32-bit value that marks a clamped offset), and all constants of the text together at most 2^22 32-bit words (a constant has the words of its type, not of its digits). A type `iN` has $1 \le N \le 16777216$ (2^24), else `WRD0206`. A type `!array<N x iW>` has $N \ge 1$, $W$ as above and $N \cdot W \le 16777216$, else `WRD0208` (a width that is not an `iN` type is `WRD0206`); the reader checks the limit before it builds anything from the numbers. A reader allocates by these limits, never by a count in the text.

Cost of the reference reader on a text of `n` bytes with `k` ops, `v` values and `s` distinct names: the header is read first, from its own line, so a text that is not a Word IR text costs one line. Lexing, the syntax tree and the building of the rows are linear in `n`; name resolution is $O(v \log v)$ (an ordered map of the names of a module) and interning names in the string pool is $O(k \log s)$; the rows are built twice, once for the verifier and once again after it passed, and the first build is freed before the second, so one IR exists at a time besides the token list and the syntax tree; the verifier is linear in `k` plus the work of the cycle rule. The token list (40 bytes a token), the syntax tree and the resolved names stay alive until the second build. Measured live peak of a read, on a text of 37 MB made of the module of a recorded design repeated (the size of the largest EPFL design): about 18.4 bytes per text byte (681 MB), of which 1.2 bytes per text byte stay as the IR; with the first IR kept alive the peak was 19.5 bytes per text byte. A hostile text whose tokens are one byte each costs at least 40 bytes per text byte before the first error, so the largest accepted text can need more than 160 GiB; a caller that reads text it does not trust bounds the size itself. The printer allocates about 5 bytes per byte of text it writes (cumulative, measured on the goldens).

## Grammar

The grammar is in EBNF. A quoted text is written as it stands, with the spaces it shows. `NL` is `\n`.

```ebnf
file        = header , { region } , { module } ;
header      = "sc.word 1" , NL ;
region      = "dp_region " , regionref , " " , string , NL ;
module      = ( "module" | "library" ) , " " , string , " {" , NL , { line } ,
              { inoutline } , { attachline } , "}" , NL ;
inoutline   = "  inout " , string , [ " vector" ] , " : " , type , NL ;
attachline  = "  attach " , string , " " , member , { ", " , member } , NL ;
member      = "port " , string , " " , range
            | "pin " , string , " " , string , " " , range
            | "drive " , string , " " , string , " " , range
            | "load " , string , " " , string , " " , range ;
range       = dec , ".." , dec ;

line        = "  " , [ results , " = " ] , op , [ " : " , types ] ,
              [ " " , regionref ] , [ " anchor " , dec , [ " high" | " op" | " pad " , dec ] ] ,
              [ " loc " , string , " " , dec , ".." , dec ] , NL ;
results     = value , { ", " , value } ;
types       = type , { ", " , type } ;
values      = value , { ", " , value } ;
type        = inttype | arraytype ;
inttype     = "i" , dec ;
arraytype   = "!array<" , dec , " x " , inttype , ">" ;
value       = "%" , namechar , { namechar } ;
regionref   = "#" , dec ;
hex         = "0x" , hexdigit , { hexdigit } ;

op          = "input " , string , [ " vector" ]
            | "output " , string , [ " vector" ] , " " , value
            | "output " , string , [ " vector" ] , [ " " , values ]
            | "const " , hex
            | "undef"
            | listop , " " , values
            | unary , " " , value
            | "icmp " , pred , " " , value , ", " , value
            | "extract " , value , ", " , dec
            | "shiftx " , value , ", " , value
            | "macc " , term , { ", " , term }
            | "replicate " , value , ", " , dec
            | "mux " , value , ", " , value , ", " , value
            | "onehot_mux " , [ "array " ] , values
            | "array_get " , value , ", " , value
            | "array_inject " , value , ", " , value , ", " , value
            | "memory " , string , [ " keep" ]
            | "read_port " , value , ", " , value
            | "write_port " , value , ", " , value , ", " , value , ", " , value , ", " , value , ", " , value , " prio " , dec
            | "tristate " , value , ", " , value
            | "reg " , string , " " , value , ", " , value ,
              [ " en " , value ] , [ " rst " , ( "sync" | "sync_en" | "async" ) , " " , value , ", " , value ] , [ " keep" ]
            | "latch " , string , " " , value , ", " , value , [ " keep" ]
            | "clock_gate " , string , " " , value , ", " , value , ", " , value
            | "inst " , string , " " , string , " (" , [ values ] , ")" ;

term        = ( "add" | "sub" ) , " " , value , [ " mul " , value ] ,
              [ " zext" | " sext" ] , [ " shl " , dec ] ;
listop       = "add" | "and" | "or" | "xor" | "concat" | "sub" | "mul" | "divu" | "divs"
            | "modu" | "mods" | "shl" | "shru" | "shrs" | "array_create" ;
unary       = "neg" | "not" | "and_r" | "or_r" | "xor_r" | "zext" | "sext" | "freeze" | "bitcast" ;
pred        = "eq" | "ne" | "ult" | "ule" | "ugt" | "uge" | "slt" | "sle" | "sgt" | "sge" ;

(* terminals, as in the table of the lexical rules *)
dec         = "0" | nonzero , { digit } ;
namechar    = letter | digit | "_" | "." ;
hexdigit    = digit | "a" | "b" | "c" | "d" | "e" | "f" ;
string      = '"' , { strchar } , '"' ;
strchar     = plainchar | escape ;
plainchar   = any character except the quote, the backslash and the control bytes ;
escape      = backslash , ( quote | backslash | "n" ) | backslash , "x" , hexdigit , hexdigit ;
```

`letter`, `digit` and `nonzero` are the ASCII letters, the ASCII digits and the digits 1 to 9; `backslash` and `quote` are the characters `\` and `"`. The first `output` form is the form in a `module`, the second the form in a `library`. The rules that the grammar does not carry follow.

- **Results.** Every op has exactly one result, except `output` (none in a `module`, one in a `library`) and `inst` (one per output of the callee, in port order, and none for a callee without outputs). The line names as many values as the op has results, and then `: ` and as many types, in the same order. A line with no result has no `=` and no type.
- **Values.** A value name is defined once per module and used only in the module that defines it. A use may come before the definition (a register reads values defined below it). The canonical writer numbers the results `%0`, `%1`, ... in line order per module; a reader takes any name that the token rule allows. The first result of an op gets the next free value, so the value order is the line order.
- **Order of lines.** The `dp_region` lines come before the first module. A module name is unique in the text, and a module does not instantiate itself, directly or through others. The text names no top module: the caller names it, or it is the module that no `inst` names.
- **Wires.** An `inout` line adds an `inout` port to the module, after the ops; it is not an op and has no value. An `attach` line is one wire of the module: its name and members, all of one width. A member is the bits `lo..hi` (`lo` included, `hi` excluded) of an `inout` port of the module (`port "name"`), of an `inout` pin of an instance (`pin "instance" "port"`, the `inout` port of the callee) or of an output pin of an instance, which drives the wire (`drive "instance" "output"`), or of an input pin of an instance of a cell, a load such as an analog input on a pad wire (`load "instance" "input"`; its operand is an `undef` or the constant 0, the bits come from the wire, `WRD0129`). An instance is named by its instance name, so a module whose instances are members of a wire has no two instances with that name (`WRD0128`). A bit is in the graph or on a wire, never both: no op reads an output pin that drives a wire, and an `inout` bit has no value (`WRD0123`). A wire has at most one driver pin (`WRD0124`), its members have one width (`WRD0125`), every bit of an `inout` port of a module with a body is on a wire (`WRD0126`) and a bit is on one wire (`WRD0127`). A wire with a port of the module as its only member is named like that port. The `inout` pins of a library module are the pins of the cell: it has no attach line. Flattening merges the wires through the `inout` ports of the modules between.
- **Ports.** The `input` lines of a module give its inputs in port order, the `output` lines its outputs in port order. A port name is unique among the inputs, outputs and `inout` ports of its module. The word `vector` after the name marks a port of one bit that the RTL declares with a range (`logic [0:0] q`): the netlist names its bit `q[0]`, where a port of one bit without the mark is the scalar `q`. A wider port is a vector already and takes no mark (`WRD0109`); the mark is not part of the port index. An `inout` port of one bit takes the mark in the same way (`inout "pad" vector : i1`), and the netlist writes its bit as `pad[0]`. `inst` binds its arguments to the inputs of the callee in port order and returns the callee outputs in port order.
- **Operand counts.** `add`, `and`, `or`, `xor` and `concat` take 2 or more operands. `sub`, `mul`, `divu`, `divs`, `modu`, `mods`, `shl`, `shru`, `shrs` take 2. `neg`, `not`, `and_r`, `or_r`, `xor_r`, `zext`, `sext`, `extract`, `replicate`, `freeze`, `bitcast` take 1. `array_create` takes 1 or more (one per element). `array_get` and `shiftx` take 2, `array_inject` 3. `macc` takes one operand for each plain term and two for each product term, in the order of the terms. `memory` takes none, `read_port` 2, `write_port` 6 and the priority `P`. `icmp` takes 2, `mux` 3, `tristate` 2, `onehot_mux` 3 or more (the select and at least two data values), `latch` 2, `clock_gate` 3. `reg` takes the clock and the data, then the enable if `en` is written, then the reset and its value if `rst` is written.
- **Region and location.** `dp_region` lines and the `#k` tag of a line belong to datapath optimisation, and `loc` is a byte range of a source file. None of them has a meaning for the value of a module; a reader parses them and may drop them. A region number is declared once: a second `dp_region` line with the same number is `WRD0203`, whatever its name. A tag names a declared region, and a declared region has an op that uses it (`WRD0202`, `WRD0207`). In `loc "f" a..b` the reference reader does not compare `a` and `b`: `a > b` is read and kept, and has no meaning. A writer writes `a <= b`.
- **Anchor.** `anchor b` marks an op that is a source of undefined bits (`undef`, `array_get`, `read_port` or `shiftx`; an anchor on any other op is `WRD0156`) and names it for the records of the passes: the base `b` is a number below 4294967295 that is unique among the anchored ops of its module (the base with its leaf is the key; a key used twice is `WRD0157`), and the optional word names a padding op of the mechanical form of that source: `high` the padding of a high index bit, `op` an anchored `undef` op, `pad d` the free value number `d` of the form (a padding op when the base names an `array_get`, `read_port` or `shiftx`; the copy of the source `undef` for one row of a split array register when the base names an `undef`: a reader tells the two apart by the kind of the base op) (`d` below 2147483648). The anchor has no meaning for the value of a module; a reader parses it and a pass that rebuilds an op carries it, as it carries the region tag. A base above the limit, or a `pad` number above it, is `WRD0201`.
- **Empty ports.** A module may have no inputs, no outputs, or neither. No rule of the verifier counts ports. A module without outputs has no behaviour to observe, and an `inst` of a callee without outputs has no result. The canonical writer numbers the regions `#0`, `#1`, ... in the order of their lines.

The reference reader works in two phases. While it reads, it finds the syntax, name, budget, width and constant errors listed after the table (`WRD0201` to `WRD0207` and `WRD0115`). When the IR is built, `craft_word::parse` runs the verifier of the Word IR and returns every error of the table, so the reference reader enforces all of them. The rules of the table are not part of the grammar. In particular `WRD0104` (a combinational cycle) and `WRD0121` (the grammar and the bit count of a register name) are checked on the built IR, never while reading: the reader takes a register name as an opaque string. A reader that does not check one of these rules must not rely on it being false.

| Code | Rule |
|---|---|
| `WRD0101` | The widths of operands and result obey the table of the ops below, and an array operand has the type that its op names (`array_get` and `array_inject` read an array and an integer index, `mux` and `reg` data have one type, a `bitcast` keeps the number of bits). |
| `WRD0142` | An array is read and made by `array_get`, `array_inject`, `bitcast`, `freeze`, `mux` and `reg` only; every other op reads and makes integers, and the select of a `mux` and the clock, enable and reset of a `reg` are integers. |
| `WRD0143` | An array type has an element, at most 2^24 bits in all, and an element width that divides its width. |
| `WRD0150` | The value of a `memory` is read only as the first operand of a `read_port` or a `write_port` (as any other operand of a port it is the same code). |
| `WRD0151` | The first operand of a `read_port` or `write_port` is the value of a `memory`. |
| `WRD0152` | The `write_port` ops of one memory have the same clock operand (the same value, not merely the same clock net). |
| `WRD0153` | A `memory` has a name that is not empty and that no other memory of its module has. |
| `WRD0154` | The result of a `memory` is an array type. |
| `WRD0155` | The priorities of the write ports of one memory rise strictly in the order of the ports. |
| `WRD0156` | Only `undef`, `array_get`, `read_port` and `shiftx` carry an anchor. |
| `WRD0157` | The key of an anchor (base and leaf) is used by one live op of a module. |
| `WRD0158` | The name of a `memory` names exactly its `N * W` bits and shares no bit with the name of another memory, `reg`, `latch` or `clock_gate` of the module. |
| `WRD0102` | The operand count obeys the rule above. |
| `WRD0104` | There is no combinational cycle by the rule of [Combinational cycles](#combinational-cycles): a word graph without instances has no cycle, and a cycle through instances needs a cycle of bits. A loop must pass a `reg`, a `latch`, the enable inputs of a `clock_gate` or a registered output of a library cell. |
| `WRD0105` | Port names are unique in a module. |
| `WRD0106` | An `inst` has one argument per input of the callee and one result per output, with the widths of the ports. |
| `WRD0107` | A region tag names a declared region, the ops of one region are in one module, and in a working IR (not a golden copy) the region is not dissolved. |
| `WRD0109` | An attribute fits its op: an `extract` inside its operand, a `replicate` count of at least 1, the reset value of an asynchronous reset is the result of a `const`. |
| `WRD0112`, `WRD0114` | Module names are unique, and the hierarchy has no recursion. |
| `WRD0115` | A constant fits its type. |
| `WRD0118`, `WRD0119` | A library module holds ports only, and its outputs have the library form. |
| `WRD0121` | The name of a `reg`, `latch` or `clock_gate` names exactly the bits of the op, and no two such names of a module share a bit. |
| `WRD0122` | A `reg` with `rst sync_en` has an `en`. |
| `WRD0160` | A `macc` has at least one term. |
| `WRD0161` | No operand of a `macc` term is wider than the result. |
| `WRD0162` | A term of a `macc` with an operand narrower than the result names its extension. |
| `WRD0163` | A term of a `macc` names an extension only when an operand is narrower than the result. |
| `WRD0164` | The shift of a `macc` term is below the result width. |
| `WRD0165` | A frozen copy holds no `macc`. |
| `WRD0123` | A bit is in the graph or on a wire, never both: no op reads an output pin that drives a wire. |
| `WRD0124` | A wire has at most one driver pin (an output pin of an instance). |
| `WRD0125` | The members of a wire have one width. |
| `WRD0126` | Every bit of an `inout` port of a module with a body is on a wire. |
| `WRD0127` | A bit is on one wire. |
| `WRD0128` | An instance on a wire has a name that no other instance of its module has. |
| `WRD0129` | A load on a wire is an input of a library module and its operand is an `undef` or the constant 0. |

The reference reader gives `WRD0201` for a syntax error, `WRD0202` for a value, region or callee that is not defined, `WRD0203` for a name defined twice, `WRD0204` for a bad header or version, `WRD0205` for a budget, `WRD0206` for a type width, `WRD0207` for an unused region, `WRD0208` for the size of an array type and `WRD0115` for a constant that does not fit.

## Values, widths and signedness

A value of type `iW` is a vector of `W` bits, bit 0 least significant. There is no signedness in a type. An op that needs it says so: `u(a)` is the unsigned integer of `a` (0 to 2^W - 1) and `s(a)` is the two's complement integer (-2^(W-1) to 2^(W-1) - 1). Every result wraps to the result width.

A constant is written as its unsigned value in lower-case hex. It must fit the type.

A value of type `!array<N x iW>` is an array of `N` elements of `W` bits, element 0 first. It holds `N * W` bits: element `k` is bits `k * W` to `k * W + W - 1`, so element 0 is in the lowest bits. `bitcast` between an array and an integer or another array is the identity on these bits. The Word IR has no ports of array type: an array stays inside a module. The value of a `memory` has an array type too: it names the memory and holds its contents (see [Memories](#memories)), and only the port ops read it. An array is read by `array_get`, `array_inject`, `bitcast`, `freeze`, `mux` and `reg` only, and a `reg` of array type is named by the bits of the whole array. The name lists the elements from element 0: the run of element `k` is the one that starts `(N - 1 - k) * W` bits above the low end of the name (`m[0:3][1:0]` names element 0 `m[0][1:0]`, the highest bits of the name, though it is the lowest bits of the value). The lowering names the register of a whole unpacked array this way, element 0 (the left bound) first: `logic [1:0] m [3:0]` is `m[3:0][1:0]`, so the run of element `k` names the element that the declaration gives index `3 - k`. A flat register named `q[7:0]` whose bits are read as `!array<4 x i2>` is named `q[1:0],q[3:2],q[5:4],q[7:6]` as an array, so every bit keeps its name (`craft_word::array_element_name`, `craft_word::array_name_of_flat`). A constant of array type is written as one hex number of all `N * W` bits, element 0 in the low digits.

## Free values and don't-care

A module may have bits that no rule fixes. The text form has no 4-state value; such a bit is a free value: it may be any value, and each free value is independent of every other one and of the same free value in an earlier or later step. The meaning of a module is the set of its behaviours over all choices of its free values. Something that holds "for a module" holds for every choice.

Free values come from eight places, each stated at its op: `undef`, an `array_get` or `read_port` whose index is not below the number of elements, a `shiftx` bit at or above the width of its operand, a division or remainder by zero, a `onehot_mux` whose select is not one-hot, a `tristate` that is off, and the initial state (every `reg`, every `latch`, every row of every `memory` and the enable latch of every `clock_gate`). The output of an `inst` of a library module is free as well (see `inst`).

An input is not a free value of the module: the caller gives every input in every step.

The reference evaluator (`craft_word::Evaluator`) reports every value with a care mask. A care bit of 1 means the bit has that value for every choice of the free values. A care bit of 0 means the evaluator makes no claim, and the bit may still be fixed (the evaluator is conservative per op, and `x ^ x` of a free `x` has care 0). The rules of the evaluator are the last column of the table of the ops. A reader that is more exact is correct, if it agrees on every bit with care 1. The examples of the page state the bits with care 0 as `x`.

## Ops

Each row gives the form of the line, the widths, and the value. In every row `W` is the width of the operands, `R` the width of the result. "Defined" in the last column is the care rule of the reference evaluator for operands that have bits with care 0.

### Ports and constants

| Id | Form | Widths | Value | Defined bits |
|---|---|---|---|---|
| `op.input` | `%v = input "name" : iW` | `W`. | The value that the caller gives. The `k`-th `input` line of a module is input `k`. | All. |
| `op.output` | `output "name" %v` | any | Output `k` of the module has the value of `%v`. The line has no result. | |
| `op.output.lib` | `%v = output "name" %i, ... : iW` (in a `library`) | `W`. | The port of a library cell. It has no driver; the listed inputs are the inputs it depends on combinationally, in input order and each once, none for a registered output. | |
| `op.const` | `%v = const 0xH : iW` | `W`. | `H`, which must be below 2^W. | All. |
| `op.const.array` | `%v = const 0xH : !array<N x iW>` | `N * W` bits. | `H`, which must be below 2^(N * W); element `k` is bits `k * W` to `k * W + W - 1`. | All. |
| `op.undef` | `%v = undef : iW` | `W`. | A free value. | None. |

### Arithmetic

| Id | Form | Widths | Value | Defined bits |
|---|---|---|---|---|
| `op.add` | `add %a, %b, ...` | `R = W`. | Sum of the operands, modulo 2^W. | Bit `i` if bit `i` and every lower bit of every operand is defined. |
| `op.sub` | `sub %a, %b` | `R = W`. | `a - b` modulo 2^W. | As `add`. |
| `op.mul` | `mul %a, %b` | `R = W`. | `a * b` modulo 2^W (the low `W` bits of the product). | As `add`. |
| `op.neg` | `neg %a` | `R = W`. | `-a` modulo 2^W. | As `add`. |
| `op.macc` | `%v = macc add %a zext shl 2, sub %b mul %c sext, add %d : iR` | `R` is the result width. Every factor has at most `R` bits. A term with a factor narrower than `R` names its extension (`zext` or `sext`, one for both factors), any other term names none. A shift is at least 1 (it is not written when it is 0) and below `R`. At least two terms. | The sum modulo 2^R of the terms. A term is `a` or `a * b`, each factor first extended to `R` bits, then shifted left by the constant shift of the term, then added (`add`) or subtracted (`sub`). A constant addend is a plain term on a `const`, a constant factor a product term on one. | Bit `i` if, in every term, the bits of every factor up to `i` less the shift (after the extension) are defined; a bit below the shift of a term is defined for that term. |
| `op.divu` | `divu %a, %b` | `R = W`. | `u(a) / u(b)` rounded down. If `b` is 0 the result is a free value of `W` bits. | All bits or none: all if both operands are fully defined and `b` is not 0. |
| `op.modu` | `modu %a, %b` | `R = W`. | `u(a)` modulo `u(b)`. If `b` is 0 the result is free. | As `divu`. |
| `op.divs` | `divs %a, %b` | `R = W`. | `s(a) / s(b)` truncated toward zero, modulo 2^W. The most negative value divided by -1 gives the most negative value. If `b` is 0 the result is free. | As `divu`. |
| `op.mods` | `mods %a, %b` | `R = W`. | `s(a) - s(b) * trunc(s(a) / s(b))`: the sign of the dividend, modulo 2^W. The most negative value modulo -1 is 0. If `b` is 0 the result is free. | As `divu`. |

Division by zero is the undefined value of CIRCT `comb` [@circt-comb], here a free value.

### Bitwise and reductions

| Id | Form | Widths | Value | Defined bits |
|---|---|---|---|---|
| `op.and` | `and %a, %b, ...` | `R = W`. | Bitwise and. | Bit `i` if every operand is defined at `i`, or some operand is a defined 0 at `i`. |
| `op.or` | `or %a, %b, ...` | `R = W`. | Bitwise or. | Bit `i` if every operand is defined at `i`, or some operand is a defined 1 at `i`. |
| `op.xor` | `xor %a, %b, ...` | `R = W`. | Bitwise xor. | Bit `i` if every operand is defined at `i`. |
| `op.not` | `not %a` | `R = W`. | Bitwise not. | The bits of the operand. |
| `op.and_r` | `and_r %a` | `R = 1`. | 1 if all bits of `a` are 1, else 0. | A defined 0 if some bit is a defined 0; a defined 1 if all bits are defined; else not defined. |
| `op.or_r` | `or_r %a` | `R = 1`. | 1 if some bit of `a` is 1, else 0. | A defined 1 if some bit is a defined 1; a defined 0 if all bits are defined; else not defined. |
| `op.xor_r` | `xor_r %a` | `R = 1`. | 1 if the number of 1 bits of `a` is odd, else 0. | Defined only if all bits are defined. |

### Comparison and shifts

| Id | Form | Widths | Value | Defined bits |
|---|---|---|---|---|
| `op.icmp.eq`, `op.icmp.ne` | `icmp eq %a, %b` | `R = 1`, both operands `W`. | `a == b` or `a != b`. | Defined if some bit is defined in both operands and differs, or if both operands are fully defined. |
| `op.icmp.ult`, `ule`, `ugt`, `uge` | `icmp ult %a, %b` | as above | The comparison of `u(a)` and `u(b)`. | Defined only if both operands are fully defined. |
| `op.icmp.slt`, `sle`, `sgt`, `sge` | `icmp slt %a, %b` | as above | The comparison of `s(a)` and `s(b)`. | As above. |
| `op.shl` | `shl %a, %b` | `R = W`, `b` has width `W` too. | `a` shifted left by `u(b)` bits, zero fill, modulo 2^W. If `u(b) >= W` the result is 0. | If `b` is not fully defined, none. Otherwise the shifted care bits, and the fill is defined. |
| `op.shru` | `shru %a, %b` | as `shl` | Logical shift right, zero fill. If `u(b) >= W` the result is 0. | As `shl`. |
| `op.shrs` | `shrs %a, %b` | as `shl` | Arithmetic shift right: the sign bit (bit `W-1`) fills from the top. If `u(b) >= W` every bit is the sign bit. | As `shl`, but the fill is defined only if the sign bit is. |

The shift amount is unsigned and has the width of the value. The ten predicates are `eq ne ult ule ugt uge slt sle sgt sge`. A comparison of operands of one bit width: `W` is the same for `a` and `b`.

### Bit selection and extension

| Id | Form | Widths | Value | Defined bits |
|---|---|---|---|---|
| `op.extract` | `%v = extract %a, L : iR` | $0 < R$, $L + R \le W$. | Bits `L` to $L + R - 1$ of `a`; bit `i` of the result is bit `L + i` of `a`. | The same bits. |
| `op.shiftx` | `%v = shiftx %a, %s : iR` | $0 < R$, `s` an integer of any width, `R` may be larger than `W`. | Bit `i` of the result is bit `u(s) + i` of `a` when $u(s) + i < W$; every other bit is a free value. | Bit `i` if `s` is fully defined and $u(s) + i < W$; else none. |
| `op.concat` | `concat %a, %b, ...` | `R` is the sum of the widths. | The first operand is the most significant: `concat %a, %b` is $a \cdot 2^{W_b} + b$. | The same bits. |
| `op.replicate` | `%v = replicate %a, N : iR` | $N \ge 1$, $R = W \cdot N$. | `N` copies of `a`, bit `i` of the result is bit `i mod W` of `a`. | The same bits. |
| `op.zext` | `%v = zext %a : iR` | `R > W`. | `a` with zero bits above. | The added bits are defined. |
| `op.sext` | `%v = sext %a : iR` | `R > W`. | `a` with copies of its bit `W-1` above. | The added bits take the care of the sign bit. |

### Arrays and fixed values

| Id | Form | Widths | Value | Defined bits |
|---|---|---|---|---|
| `op.array_create` | `%v = array_create %e0, %e1, ... : !array<N x iW>` | `N` operands of width `W`, no array. | The array whose element `k` is `ek`. | The same bits. |
| `op.array_get` | `%v = array_get %a, %i : iW` | `a` is `!array<N x iW>`, `i` an integer of any width, `R = W`. | Element `u(i)` of `a`. If `u(i) >= N` the result is a free value of `W` bits. | The bits of the element if `i` is fully defined and below `N`; else none. |
| `op.array_inject` | `%v = array_inject %a, %i, %e : !array<N x iW>` | `a` is `!array<N x iW>`, `i` an integer of any width, `e` has width `W`, the result has the type of `a`. | `a` with element `u(i)` set to `e`. If `u(i) >= N` the result is `a`. | If `i` is fully defined and below `N`: the bits of `a` outside the element and the bits of `e`; if it is fully defined and not below `N`: the bits of `a`. Otherwise a bit is defined if that bit of `a` and the same bit of `e` are both defined and equal. |
| `op.bitcast` | `%v = bitcast %a : T` | `T` is any type with the number of bits of `a`. | The same bits as `a`, in the type `T`. | The same bits. |
| `op.freeze` | `%v = freeze %a : T` | `T` is the type of `a`. | The value of `a`. A bit of `a` that is a free value takes one value, and every reader of `%v` sees it. | The care bits of `a`: the evaluator does not tell that two readers see one value, so it gives such a bit as not defined. |

An index is an integer of any width. `mux` and `reg` take arrays of one type in their data operands and give the same type.

### Memories

| Id | Form | Widths | Value | Defined bits |
|---|---|---|---|---|
| `op.memory` | `%m = memory "name" [keep] : !array<N x iW>` | The type has `N` rows of `W` bits, at least one row. No operand. | The memory: its value is the handle that the port ops name, and the contents of its rows. See [Memories](#memories). | |
| `op.read_port` | `%v = read_port %m, %a : iW` | `m` is a memory of rows of `W` bits, `a` an integer of any width, `R = W`. | Row `u(a)` of the contents of `m` in this step. If `u(a) >= N` the result is a free value of `W` bits. | The bits of the row if `a` is fully defined and below `N`; else none. |
| `op.write_port` | `write_port %m, %clk, %a, %en, %d, %k prio P` | `m` is a memory of rows of `W` bits, `clk` and `en` have 1 bit, `a` is an integer of any width, `d` and `k` have `W` bits. No result. | At the rising edge of `clk`, if `en` is 1: the bits of row `u(a)` where `k` is 1 take the bits of `d`. If `u(a) >= N` nothing is written. | |

### Selection and tri-state

| Id | Form | Widths | Value | Defined bits |
|---|---|---|---|---|
| `op.mux` | `mux %s, %t, %f` | `s` has 1 bit, `t`, `f` and the result `W`. | `t` if `s` is 1, else `f`. | If `s` is defined, the bits of the chosen operand. Otherwise bit `i` is defined if `t` and `f` are both defined and equal at `i`. |
| `op.onehot_mux` | `onehot_mux [array] %s, %d0, %d1, ...` | `s` has `N` bits, there are $N \ge 2$ data values of width `W`, `R = W`. | `d_i` if exactly one bit of `s` is set and it is bit `i`. If no bit or two or more bits are set, the result is `undef` of `W` bits (a free value for this use). | The bits of `d_i` if `s` is fully defined with one bit set; else none. |
| `op.tristate` | `tristate %e, %d` | `e` has 1 bit, `d` and the result `W`. | `d` if `e` is 1. If `e` is 0 the result is a free value. | The bits of `d` if `e` is defined and 1; else none. |

The mark `array` on a `onehot_mux` says that the op is the decoded read of an array with a computed index; it does not change the value, and synthesis may keep the read together as a region. Any other attribute of the op is `WRD0131`.

A value has one driver. `tristate` is the only op whose result can be free because of a control value. At an output port the same value is a high-impedance driver in the circuit; the text form has no `z`, and for a module the value is `e ? d : free`. A module that exports the enable of a tri-state output does so as an extra output port named `<port>#en` (an ordinary output with that string as its name), after the declared outputs.

### State and hierarchy

| Id | Form | Value |
|---|---|---|
| `reg.plain` | `%v = reg "name" %clk, %d : iW` | See [State](#state). |
| `reg.en` | `... %clk, %d en %e : iW` | |
| `reg.sync` | `... %clk, %d rst sync %r, %rv : iW` | |
| `reg.async` | `... %clk, %d rst async %r, %rv : iW` | |
| `reg.en.sync` | `... %clk, %d en %e rst sync %r, %rv : iW` | |
| `reg.en.async` | `... %clk, %d en %e rst async %r, %rv : iW` | |
| `reg.en.sync_en` | `... %clk, %d en %e rst sync_en %r, %rv : iW` | |
| `latch` | `%v = latch "name" %en, %d : iW` | |
| `clock_gate` | `%v = clock_gate "name" %clk, %en, %te : i1` | |
| `inst.module` | `%v, ... = inst "callee" "name" (%a, ...) : iW, ...` | See [Instances](#instances). |
| `inst.library` | the same, with a `library` callee | |

Widths of state ops: `clk`, `en`, `e`, `r`, `te` and the result of a `clock_gate` have 1 bit; `d`, `rv` and the result of a `reg` or `latch` have `W` bits.

## State

State ops are the sources of a module: their results are the present state, and the combinational logic reads them. The state has an initial value. A `reg` without a reset, a `latch` and the enable latch of a `clock_gate` start as free values. A register with an asynchronous reset starts as free too; its reset takes effect when the reset signal is 1.

**Steps.** The meaning of a module is given in steps of one clock: in one step the caller gives the inputs, the combinational logic and the present state give the outputs, and then one rising clock edge ends the step and makes the next state. The clock is the value that the `clk` operands of the registers share (or the output of a `clock_gate` of it). The examples on this page name the clock input `clk` and leave it out of the step lines.

**`reg`.** A rising-edge register: it takes its next state at a rising edge of its `clk` operand. A falling-edge register, or one with an active-low control, uses a `not` on the operand. Let `state` be the present state:

- With no `rst` and no `en`: next state is `d`.
- `en`: next state is `d` if `en` is 1, else `state`.
- `rst sync`: if `r` is 1 at the edge, the next state is `rv`; otherwise as without `rst`. The register output seen in the step of `r` is still the old state: the reset takes effect at the next step. `rv` may be any value of width `W`.
- `rst async`: while `r` is 1 the output of the register is `rv`, in the same step, from `r` alone (no clock needed), and the state takes `rv` too. When `r` is 0 the output is `state`. The reset value `rv` must be the result of a `const`.
- `rst sync_en`: a synchronous reset that acts only while `en` is 1: the enable has priority over this reset. It needs `en` (`WRD0122` otherwise) and `rv` may be any value of width `W`.
- Otherwise the reset has priority over the enable.

The next state with reset and enable is `r ? rv : (en ? d : state)`, in the sync and in the async form; in the async form the output is `r ? rv : state`. With `rst sync_en` it is `en ? (r ? rv : d) : state`. A free enable or reset keeps the bits on which both choices agree (the evaluator rule of `mux`).

**`keep`.** The word `keep` ends a `reg` or a `latch`: the RTL declares the variable with `(* keep *)`. It does not change the value. Synthesis removes no marked element, however little reads it, and keeps the logic that it needs.

**`latch`.** Transparent while `en` is 1: the output is `d`. While `en` is 0 the output holds the last value. Within a step, the output is `en ? d : state`, and the state becomes that output.

**`clock_gate`.** `clk & latch(en | te)`, where the latch is transparent while `clk` is 0. `te` is required; tie it to `const 0` when there is none. The result is a clock, not data. A register clocked by the result of a gate takes its edge in a step exactly when `en | te` is 1 in that step, and holds its state otherwise; so a gate is a clock enable of the registers it drives. The latch holds `en | te` as sampled while the clock is low, so within a step the value that counts is the value of `en | te` before the rising edge.

**Clocking.** A clock, and the result of a `clock_gate`, may pass through an `inst`, as an argument and as a result of the callee, and through the ports of a module; the clock of a register is found by following the value through them. A `clock_gate` result that is driven to an `output` port or to an `inst` argument is a clock when it ends at the `clk` operand of a `reg` and data when anything else reads it. A module has one clock if every `reg` has the same `clk` operand, or the result of a `clock_gate` of it. A `reg` clocked by any other value, a `latch` that is not the enable latch of a `clock_gate`, and a module in which the result of a `clock_gate` is read as data are not covered by the single clock rule above; the text form allows them, and their meaning needs the real time of the clock edges.

## Memories

A `memory` is state: `N` rows of `W` bits, each row a register of its own that starts as a free value. Its value is not a number: it is a handle of the type `!array<N x iW>` that names the memory and stands for its present contents, row 0 in the lowest bits. Only a `read_port` and a `write_port` read it, as their first operand (`WRD0150`, `WRD0151`); the evaluator takes the contents as a free value like the result of a `reg`. The name names all `N * W` bits of the memory in the form of a register name (`m[0:15][7:0]` for 16 rows of 8 bits, see [Names of registers](#names-of-registers)), shares no bit with the name of another memory, register, latch or clock gate of the module (`WRD0158`), and no other memory of the module has it (`WRD0153`); two designs pair their memories by it, and the register that replaces a memory has its name. The word `keep` ends the op as for a `reg`: synthesis removes no marked memory. A memory has at most 2^24 bits in all, as an array has.

**Read.** A `read_port` is combinational: in a step it gives row `u(a)` of the contents that the memory holds in that step, so a write of the same step is seen from the next step on. An address that is not below `N` gives a free value, one for each `read_port` (the rule of `array_get`). A memory has any number of read ports, and a read port makes no state.

**Write.** A `write_port` acts at the rising edge of its `clk` operand, with the values of the step: when `en` is 1, the bits of row `u(a)` for which `k` has a 1 take the bits of `d`, and the other bits of the row keep their value. When `u(a) >= N` nothing is written. An `en` or a mask bit that is free, or an address that is not fully defined, keeps the bits on which the write and no write agree (a free address may reach any row). A memory has any number of write ports and they all have the same clock operand (`WRD0152`). A write port makes no value; it is read by nothing and no pass may remove it for that.

**Priority.** Each `write_port` ends with `prio P`, a number. The write ports of one memory act in the order of their priorities, the lowest first, so where two ports write the same bit of the same row at the same edge, the port with the higher priority wins. The priorities of a memory rise strictly in the order of its ports in the module (`WRD0155`), so a text lists the ports in priority order and a gap is allowed. The priority is part of the meaning: a pass that rebuilds, reorders or merges ports of a memory keeps it or proves equal meaning first.

The next contents of row `r` are the old row, changed by each port in turn in the order of priority: `row = (row & ~m) | (d & m)` where `m` is `k` if `en` is 1 and `u(a) = r`, else 0.

## Instances

`%r1, %r2 = inst "callee" "name" (%a1, %a2) : i8, i1` instantiates the module `callee`. The instance has the meaning of a copy of the callee with its inputs bound to the arguments and its outputs given as the results. Each instance has its own state. The callee is defined in the text, before or after the instance. The instance name is a string; it names the instance in its module.

A **library module** (`library "cell" { ... }`) stands for a cell of a cell library. It has ports and no body, and its name is the name of the cell. The text form gives it no function: the result of an `inst` of a library module is a free value in every step, and the listed dependencies of its outputs only say which inputs the output can depend on (for the cycle rule). A reader gets the function of the cell from the library, not from the text.

## Combinational cycles

A module has a combinational cycle (`WRD0104`) in exactly these cases, and a reader must report `WRD0104` in them and in no other.

1. **Without instances.** Take the **word graph** of the module with every `inst` removed: one node for each value and an edge from each operand of an op to its result, except the operands of `reg` and `latch` (a `write_port` has no result and makes no edge) and the `en` and `te` operands of `clock_gate`. If this graph has a cycle, the module has a combinational cycle, also when no bit depends on itself: `%1 = extract %2, 0 : i4` with `%2 = concat %1, %0 : i8` is a cycle. A reader orders the ops of a module by value.
2. **Through instances.** Otherwise, a cycle of the word graph that passes an `inst` (a result of an `inst` read by its own arguments, through ops and other instances) is a combinational cycle only if the **bit graph** has a cycle. The bit graph has one node for every bit of every value of the module and, for every result bit of every op, an edge from each operand bit that the result bit reads, by the table below. The graph does not look at values: a `mux` with a constant select reads both data operands.
3. **Bounds.** The reference reader builds the bit graph only for the values on a cycle of the word graph, and stops, and reports the cycle of the word graph, when one bit graph has more than 2^27 nodes or when a summary of a callee (the bits of the inputs that each output bit reads, see below) needs more than 2^26 words of 8 bytes. The nodes are one per bit of those values, one per bit for each chain of an op of the rule `prefix` or of a variable `shift`, one per bit of the first operand for the chain of a variable `shiftx`, one extra node for each other op that reads all bits (`all`, the select of `onehot_mux`, the amount of a `shift`, the index of `array_get` and `array_inject`, the start of a variable `shiftx`, `clock_gate`), and one for each class of an instance (the input bits that reach the same output bits); the words are the live bit sets of the summary and its lists of classes, two numbers to a word. A reader with other bounds may report a cycle for a module that the reference accepts, and must not accept a module that the reference reports for a bit cycle.

`W` is the width of the first operand, `R` the width of the result, `j` a result bit.

| Op | Rule | Result bit `j` reads |
|---|---|---|
| `input` | `none` | nothing |
| `output` | `none` | nothing (a module output has no result) |
| `output.lib` | `all` | every bit of the listed inputs of the library cell |
| `const` | `none` | nothing |
| `undef` | `none` | nothing |
| `freeze` | `same` | bit `j` of the operand |
| `bitcast` | `same` | bit `j` of the operand |
| `array_create` | `array_create` | bit `j mod W` of operand $\lfloor j / W \rfloor$ (element 0 is in the low bits) |
| `array_get` | `array_get` | every bit of the index and bit `k * R + j` of the array for each element `k` ($0 \le k < W / R$) |
| `array_inject` | `array_inject` | every bit of the index, bit `j` of the array and bit `j mod W_v` of the new element (`W_v` is its width) |
| `memory` | `none` | nothing: a memory cuts every path |
| `read_port` | `all` | every bit of both operands |
| `write_port` | `none` | nothing (a write port has no result) |
| `add` | `prefix` | bits `0` to `j` of every operand |
| `sub` | `prefix` | bits `0` to `j` of both operands |
| `mul` | `prefix` | bits `0` to `j` of both operands |
| `neg` | `prefix` | bits `0` to `j` of the operand |
| `divu` | `all` | every bit of both operands |
| `divs` | `all` | every bit of both operands |
| `modu` | `all` | every bit of both operands |
| `mods` | `all` | every bit of both operands |
| `and` | `same` | bit `j` of every operand |
| `or` | `same` | bit `j` of every operand |
| `xor` | `same` | bit `j` of every operand |
| `not` | `same` | bit `j` of the operand |
| `and_r` | `all` | every bit of the operand |
| `or_r` | `all` | every bit of the operand |
| `xor_r` | `all` | every bit of the operand |
| `icmp` | `all` | every bit of both operands |
| `shl` | `shift` | see below |
| `shru` | `shift` | see below |
| `shrs` | `shift` | see below |
| `extract` | `extract` | bit `L + j` of the operand |
| `shiftx` | `shiftx` | see below |
| `macc` | `all` | every bit of every operand |
| `concat` | `concat` | the bit of the operand that it comes from: with operand `i` of width `Wi`, result bit `j` is bit `j - (sum of the widths after i)` of the operand `i` that holds it |
| `replicate` | `replicate` | bit `j mod W` of the operand |
| `zext` | `zext` | bit `j` of the operand if `j < W`, else nothing |
| `sext` | `sext` | bit `j` of the operand if `j < W`, else its bit `W - 1` |
| `mux` | `mux` | bit 0 of the select and bit `j` of both data operands |
| `onehot_mux` | `onehot_mux` | every bit of the select and bit `j` of every data operand |
| `tristate` | `tristate` | the enable and bit `j` of the data |
| `reg` | `none` | nothing: a register cuts every path |
| `latch` | `none` | nothing: a latch cuts every path |
| `clock_gate` | `clock_gate` | every bit of the clock; not `en`, not `te` |
| `inst` | `inst` | the bits of the arguments that the callee reads, see below |

- **Shifts.** If the amount is a `const` of value `k`, the amount is not read, and result bit `j` reads bit `j - k` of the first operand for `shl` (nothing if `j < k`), bit `j + k` for `shru` (nothing if $j + k \ge W$) and bit $\min(j + k, W - 1)$ for `shrs`. Otherwise every bit of the amount is read, and `shl` reads bits `0` to `j` of the first operand, `shru` and `shrs` bits `j` to `W - 1`.
- **Shiftx.** If the start is a `const` of value `k`, the start is not read, and result bit `j` reads bit `j + k` of the first operand (nothing if $j + k \ge W$). Otherwise every bit of the start is read, and result bit `j` reads bits `j` to `W - 1` of the first operand (nothing of the first operand if $j \ge W$).
- **Instances.** The callee has its own bit graph. Result bit `j` of the `inst` reads argument bit `i` if output bit `j` of the callee is reachable from input bit `i` in the bit graph of the callee, with its own instances replaced the same way. A library module has no body: its output bit reads every bit of each input listed for it.
- **Widths that break the rules.** An op whose operand widths break the width rule of its row (`WRD0101`) has the rule `all`, except `clock_gate`, which keeps `clock_gate`.

## Names of registers

The name of a `reg`, `latch` or `clock_gate` lists the declared name of each bit the op holds, as a reader of the RTL writes it. A register that holds part of a variable names each bit by its index in the declared variable, never by its place in the register.

The name is a string of the text form. After the string is decoded (see the lexical rules) the name has this grammar:

```ebnf
regname  = item , { "," , item } ;
item     = { piece , "." } , piece ;
piece    = ident , { selector } ;
selector = "[" , int , "]" | "[" , int , ":" , int , "]" ;
ident    = identpart , { identpart } ;
identpart = plain | "\" , anychar ;
plain    = any character except "\" "," "." "[" "]" ;
int      = [ "-" ] , digit , { digit } ;
```

- **Pieces and items.** A piece is an identifier and selectors. Pieces joined by `.` are the levels of a hierarchical name: a generate block, an interface instance, a struct member, a variable. The pieces before the last piece of an item carry selectors that are single indexes only (`g[1].cnt.c`: the iteration `1` of the generate loop `g`). The reference reader is wider: it takes everything before the dimension selectors as text. A name outside this grammar is not written by the frontend, and a reader may refuse it.
- **Bit selectors.** The selectors of the last piece of an item are its dimension selectors. `[i]` is one index. `[i:j]` runs from the index `i`, for the most significant bit, to the index `j`, for the least, one step at a time in the direction from `i` to `j`; `i` may be below `j` for a variable declared with an ascending range (`logic [0:7] q`). A variable with several packed dimensions, an unpacked array of vectors, or both have several selectors on the last piece (`m[3:0][7:0]`, `mem[3][7:0]`). A one-bit variable has no selector (`q`). An int is a decimal number that fits a signed 64-bit integer. The writer writes no leading zeros and no `+`; the reference reader reads `007` as 7.
- **Number of bits.** An item holds the product of the lengths of its selectors, a selector `[i]` has length 1 and `[i:j]` has length $\lvert i - j \rvert + 1$. The name holds the sum over its items. An item with no selector holds one bit. A name that holds a different number of bits than the width of its op, an empty name and an item with an empty identifier are errors (`WRD0121`).
- **Escapes.** A backslash quotes the next character of the name, so an identifier that holds a comma, a dot, a bracket or a backslash is not taken for syntax. The writer quotes exactly these five characters in an identifier. A trailing backslash that quotes nothing belongs to the identifier. `a\,b[3:0]` is one item with the identifier `a\,b` and one selector. `foo\[3\]` is a one-bit item whose identifier is `foo[3]`.
- **Escaped identifiers of the RTL.** An escaped identifier of the RTL language (`\blk.c ` in IEEE 1800-2023, 5.6.1 [@ieee1800-2023]) has the identifier text that follows the backslash, up to the white space. Its characters are written with the quoting above: `\blk.c ` becomes `blk\.c`, and `\a[0] ` becomes `a\[0\]`, a scalar.
- **Two escape levels.** The name is itself written inside a string of the text form, in which the backslash is quoted again. The name `blk\.c[3:0]` is written `"blk\\.c[3:0]"`, and the name `a\,b[1:0]` is written `"a\\,b[1:0]"`.
- **Generate blocks.** A variable in a generate block has the block as a piece. A named block `g` of a loop is `g[k]` where `k` is the value of the loop variable of the iteration (it may be negative); a named block of an if or case generate is `g`. An unnamed generate construct is called `genblk<n>` where `n` is the 1-based number of the construct among all generate constructs of its scope, named or not (a standalone named block counts too), with leading zeros added to `n` while `genblk<n>` is already the name of a declaration of the scope (IEEE 1800-2023, 27.6 [@ieee1800-2023]); an unnamed loop gives `genblk<n>[k]`. In the module of the frontend test `gen_names` the constructs are, in order, a plain named block `first`, a named loop `g`, an unnamed loop and an unnamed `if`. The variables are `first.d`, `g[0].c` and `g[1].c`, `genblk3[0].c` and `genblk3[1].c` (the unnamed loop is the third construct, because a plain named block counts like any other construct), and `genblk4.c`. Nested blocks add pieces: `g[1].h[0].c`.
- **Static variables of procedures.** A variable declared in a block of a procedure that is static by default is a variable of the module, named by the path of the blocks: a named block `named` gives `named.d[3:0]`. A block without a name is named after its place in the source, `$b<file>_<offset>`: `<file>` is the number of the source file in the frontend exchange and `<offset>` the byte where the block starts in it, so the piece cannot be derived from the source text alone (`$b0_274.c[3:0]` is the variable `c` of the unnamed block that starts at byte 274 of file 0). The identifiers are quoted as above; `$` is an ordinary character.
- **Redefined names.** The frontend gives every variable of a module a name of its own. A second declaration with a name that the module already has (an error of the RTL that the worker reports) gets the suffix `$redefined<k>` on its whole path, with `k` counting from 1: `c$redefined1[3:0]`.
- **Struct members and interface instances.** A member of a struct variable is a piece after the variable (`s.f[3:0]`); an interface instance is a piece before the signal (`bus.data[7:0]`). An element of an array of interface instances carries its declared index on the instance piece (`bus[2].x[3:0]`). The identifiers are quoted as above.
- **Bit order of an item.** The bits of an item are listed from the most significant to the least significant. The first selector changes slowest and the last selector fastest; each range runs from its first to its second index. The item `m[3:0][7:0]` lists `m[3][7]`, `m[3][6]`, down to `m[3][0]`, then `m[2][7]`, down to `m[0][0]`.
- **Comma lists.** A register that the frontend makes from several variables, or from several ranges of one variable, has several items separated by commas. The first item holds the most significant bits of the register and the last item the least significant ones. The bits of the register are the bits of the items in the order of the list. A register is split into items when its bits do not form one run of one item: bits of two rows of a matrix (`q[1][1:0],q[0][7:6]`), a struct member and another member (`q.g,q.f[3:2]`), or several variables.
- **The label of a bit.** The label of a bit is the text of the item up to its dimension selectors, as written (backslashes included), followed by `[k]` for the index of each dimension selector. Two registers, latches or clock gates of a module never share a label. A one-bit item with no selector has the item text as its label.

The bit with the value index `b` (bit 0 is the least significant) of a register of `W` bits has the label of position `W - 1 - b` in the list of all labels, taken in the order of the items and, within an item, in the bit order above.

| Declaration | Bits held | Name | Bit 0, bit 1, ... |
|---|---|---|---|
| `logic [7:0] q` | bits 7 to 4 | `q[7:4]` | `q[4]`, `q[5]`, `q[6]`, `q[7]` |
| `logic [11:4] q` | the lowest four | `q[7:4]` | `q[4]`, `q[5]`, `q[6]`, `q[7]` |
| `logic [0:7] q` | the lowest four bits (bit 0 is `q[7]`) | `q[4:7]` | `q[7]`, `q[6]`, `q[5]`, `q[4]` |
| `logic [0:7] q` | bits 7 to 4 (the highest four) | `q[0:3]` | `q[3]`, `q[2]`, `q[1]`, `q[0]` |
| `logic [3:0][7:0] m` | all | `m[3:0][7:0]` | `m[0][0]`, `m[0][1]`, ..., `m[0][7]`, `m[1][0]`, ..., `m[3][7]` |
| `logic [3:0][7:0] m` | bits 6 to 9 | `m[1][1:0],m[0][7:6]` | `m[0][6]`, `m[0][7]`, `m[1][0]`, `m[1][1]` |
| `logic [7:0] mem [0:3]` | element 3 | `mem[3][7:0]` | `mem[3][0]`, `mem[3][1]`, ... |
| a struct member `s.f` of `logic [3:0]` and a bit `s.g` | `s.g` and `s.f[3:2]` | `s.g,s.f[3:2]` | `s.f[2]`, `s.f[3]`, `s.g` |
| a variable `valid`, a vector `tag` of `ents[0]` | both | `ents[0].valid,ents[0].tag[3:0]` | `ents[0].tag[0]`, ..., `ents[0].tag[3]`, `ents[0].valid` |
| `logic q` | one bit | `q` | `q` |
| a loop variable of an unnamed generate | 4 bits | `genblk3[1].c[3:0]` | `genblk3[1].c[0]`, ..., `genblk3[1].c[3]` |
| an escaped identifier `\a,b ` with a vector | 2 bits | `a\,b[1:0]` | `a\,b[0]`, `a\,b[1]` |
| an escaped identifier `\foo[3] ` | one bit | `foo\[3\]` | `foo\[3\]` |

A type with no declared range counts as `[W-1:0]`, and a one-bit scalar has no selector.

## Examples

Every example is an `sc.word` block and then an `expect` block with the result. The top module of an example is the last module of its block. A line `step n: ...` gives the values of the inputs of step `n` (steps count from 0, the clock input `clk` is not listed) and, after `->`, the value of every output in that step. The outputs of a step are read after the combinational logic has settled and before the clock edge that ends the step. Values are written in lower-case hex with $\lceil W/4 \rceil$ digits, without `0x`. A bit is defined when the evaluator reports care 1 for it and its value is the same for every choice of the free values that the evaluator does not take (the initial state of registers and latches and the results of library instances). A digit is `x` only when none of its bits (the bits within the width) is defined; a reader may give any value there. Any other digit stands for defined bits of that value. An example never has a digit whose bits are partly defined; there is no form for it.

Constants and widths:

```sc.word
sc.word 1
module "top" {
  %0 = const 0x2a : i8
  %1 = const 0x0 : i1
  %2 = const 0x2ffffffffffffffff : i70
  output "y" %0
  output "z" %1
  output "w" %2
}
```

```expect
step 0: -> y=2a z=0 w=02ffffffffffffffff
```

A module with no inputs and no outputs:

```sc.word
sc.word 1
module "top" {
  %0 = const 0x1 : i1
}
```

```expect
step 0: ->
```

Arithmetic, with a region tag and a source location:

```sc.word
sc.word 1
dp_region #0 "mac"
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = input "c" : i8
  %3 = add %0, %1, %2 : i8 #0
  %4 = sub %0, %1 : i8 loc "top.sv" 10..24
  %5 = mul %0, %1 : i8
  %6 = neg %0 : i8
  output "sum" %3
  output "diff" %4
  output "prod" %5
  output "neg" %6
}
```

```expect
step 0: a=c8 b=64 c=01 -> sum=2d diff=64 prod=20 neg=38
step 1: a=05 b=0a c=ff -> sum=0e diff=fb prod=32 neg=fb
```

Division, remainder and division by zero (a free result):

```sc.word
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = divu %0, %1 : i8
  %3 = modu %0, %1 : i8
  %4 = divs %0, %1 : i8
  %5 = mods %0, %1 : i8
  output "qu" %2
  output "ru" %3
  output "qs" %4
  output "rs" %5
}
```

```expect
step 0: a=f9 b=02 -> qu=7c ru=01 qs=fd rs=ff
step 1: a=80 b=ff -> qu=00 ru=80 qs=80 rs=00
step 2: a=07 b=00 -> qu=xx ru=xx qs=xx rs=xx
step 3: a=f9 b=fe -> qu=00 ru=f9 qs=03 rs=ff
```

Bitwise ops and reductions:

```sc.word
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = input "c" : i8
  %3 = and %0, %1, %2 : i8
  %4 = or %0, %1 : i8
  %5 = xor %0, %1 : i8
  %6 = not %0 : i8
  %7 = and_r %0 : i1
  %8 = or_r %0 : i1
  %9 = xor_r %0 : i1
  output "and3" %3
  output "or" %4
  output "xor" %5
  output "not" %6
  output "andr" %7
  output "orr" %8
  output "xorr" %9
}
```

```expect
step 0: a=f0 b=3c c=ff -> and3=30 or=fc xor=cc not=0f andr=0 orr=1 xorr=0
step 1: a=ff b=00 c=0f -> and3=00 or=ff xor=ff not=00 andr=1 orr=1 xorr=0
step 2: a=07 b=01 c=03 -> and3=01 or=07 xor=06 not=f8 andr=0 orr=1 xorr=1
step 3: a=00 b=ff c=aa -> and3=00 or=ff xor=ff not=ff andr=0 orr=0 xorr=0
```

An `undef` operand: a defined 0 decides an `and`, a defined 1 decides an `or`, and a `xor` stays free.

```sc.word
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = undef : i8
  %2 = and %0, %1 : i8
  %3 = or %0, %1 : i8
  %4 = xor %0, %1 : i8
  output "and" %2
  output "or" %3
  output "xor" %4
}
```

```expect
step 0: a=0f -> and=0x or=xf xor=xx
step 1: a=00 -> and=00 or=xx xor=xx
step 2: a=ff -> and=xx or=ff xor=xx
```

Comparison, all ten predicates:

```sc.word
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = icmp eq %0, %1 : i1
  %3 = icmp ne %0, %1 : i1
  %4 = icmp ult %0, %1 : i1
  %5 = icmp ule %0, %1 : i1
  %6 = icmp ugt %0, %1 : i1
  %7 = icmp uge %0, %1 : i1
  %8 = icmp slt %0, %1 : i1
  %9 = icmp sle %0, %1 : i1
  %10 = icmp sgt %0, %1 : i1
  %11 = icmp sge %0, %1 : i1
  output "eq" %2
  output "ne" %3
  output "ult" %4
  output "ule" %5
  output "ugt" %6
  output "uge" %7
  output "slt" %8
  output "sle" %9
  output "sgt" %10
  output "sge" %11
}
```

```expect
step 0: a=fe b=01 -> eq=0 ne=1 ult=0 ule=0 ugt=1 uge=1 slt=1 sle=1 sgt=0 sge=0
step 1: a=05 b=05 -> eq=1 ne=0 ult=0 ule=1 ugt=0 uge=1 slt=0 sle=1 sgt=0 sge=1
step 2: a=01 b=80 -> eq=0 ne=1 ult=1 ule=1 ugt=0 uge=0 slt=0 sle=0 sgt=1 sge=1
```

Shifts, with an amount at and above the width:

```sc.word
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2 = shl %0, %1 : i8
  %3 = shru %0, %1 : i8
  %4 = shrs %0, %1 : i8
  output "shl" %2
  output "shru" %3
  output "shrs" %4
}
```

```expect
step 0: a=96 b=02 -> shl=58 shru=25 shrs=e5
step 1: a=96 b=08 -> shl=00 shru=00 shrs=ff
step 2: a=16 b=ff -> shl=00 shru=00 shrs=00
step 3: a=97 b=07 -> shl=80 shru=01 shrs=ff
```

Extract, concatenation, replication and extension:

```sc.word
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = extract %0, 2 : i4
  %2 = concat %1, %0, %1 : i16
  %3 = replicate %1, 3 : i12
  %4 = zext %1 : i8
  %5 = sext %1 : i8
  output "s" %1
  output "cat" %2
  output "rep" %3
  output "z" %4
  output "sx" %5
}
```

```expect
step 0: a=a5 -> s=9 cat=9a59 rep=999 z=09 sx=f9
step 1: a=3c -> s=f cat=f3cf rep=fff z=0f sx=ff
step 2: a=00 -> s=0 cat=0000 rep=000 z=00 sx=00
```

Selection with `mux`, also with a free select (the bits on which both inputs agree stay defined):

```sc.word
sc.word 1
module "top" {
  %0 = input "s" : i1
  %1 = input "a" : i8
  %2 = input "b" : i8
  %3 = undef : i1
  %4 = mux %0, %1, %2 : i8
  %5 = mux %3, %1, %2 : i8
  output "y" %4
  output "z" %5
}
```

```expect
step 0: s=1 a=f0 b=ff -> y=f0 z=fx
step 1: s=0 a=f0 b=ff -> y=ff z=fx
step 2: s=1 a=12 b=12 -> y=12 z=12
```

`onehot_mux`: bit `i` of the select picks data value `i`; a select that is not one-hot gives `undef`.

```sc.word
sc.word 1
module "top" {
  %0 = input "sel" : i3
  %1 = input "a" : i8
  %2 = input "b" : i8
  %3 = input "c" : i8
  %4 = onehot_mux %0, %1, %2, %3 : i8
  output "y" %4
}
```

```expect
step 0: sel=1 a=11 b=22 c=33 -> y=11
step 1: sel=2 a=11 b=22 c=33 -> y=22
step 2: sel=4 a=11 b=22 c=33 -> y=33
step 3: sel=0 a=11 b=22 c=33 -> y=xx
step 4: sel=3 a=11 b=22 c=33 -> y=xx
step 5: sel=7 a=11 b=22 c=33 -> y=xx
```

`tristate`:

```sc.word
sc.word 1
module "top" {
  %0 = input "en" : i1
  %1 = input "d" : i8
  %2 = tristate %0, %1 : i8
  output "y" %2
}
```

```expect
step 0: en=1 d=5a -> y=5a
step 1: en=0 d=5a -> y=xx
```

A register without reset: the output is the state before the edge.

```sc.word
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i8
  %2 = reg "q[7:0]" %0, %1 : i8
  output "q" %2
}
```

```expect
step 0: d=11 -> q=xx
step 1: d=22 -> q=11
step 2: d=33 -> q=22
```

A register with an enable:

```sc.word
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i8
  %2 = input "en" : i1
  %3 = reg "q[7:0]" %0, %1 en %2 : i8
  output "q" %3
}
```

```expect
step 0: d=aa en=1 -> q=xx
step 1: d=bb en=0 -> q=aa
step 2: d=cc en=0 -> q=aa
step 3: d=dd en=1 -> q=aa
step 4: d=00 en=0 -> q=dd
```

A register with a synchronous reset to a value that is an input:

```sc.word
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i4
  %2 = input "rst" : i1
  %3 = input "v" : i4
  %4 = reg "q[3:0]" %0, %1 rst sync %2, %3 : i4
  output "q" %4
}
```

```expect
step 0: d=1 rst=1 v=a -> q=x
step 1: d=2 rst=0 v=b -> q=a
step 2: d=3 rst=0 v=b -> q=2
```

A register may read its own output, and an operand may be defined later in the module than the op that reads it (here `%4` is read by `%3`):

```sc.word
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "rst" : i1
  %2 = const 0x0 : i1
  %3 = reg "q" %0, %4 rst sync %1, %2 : i1
  %4 = not %3 : i1
  output "q" %3
}
```

```expect
step 0: rst=1 -> q=x
step 1: rst=0 -> q=0
step 2: rst=0 -> q=1
step 3: rst=0 -> q=0
```

A register with an enable and a synchronous reset: the reset wins, and it takes effect in the next step.

```sc.word
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i4
  %2 = input "en" : i1
  %3 = input "rst" : i1
  %4 = const 0x5 : i4
  %5 = reg "q[3:0]" %0, %1 en %2 rst sync %3, %4 : i4
  output "q" %5
}
```

```expect
step 0: d=3 en=0 rst=1 -> q=x
step 1: d=7 en=1 rst=0 -> q=5
step 2: d=9 en=0 rst=0 -> q=7
step 3: d=1 en=1 rst=1 -> q=7
step 4: d=0 en=0 rst=0 -> q=5
```

A register with an enable and a synchronous reset under the enable: the reset acts only in a step in which the enable is 1.

```sc.word
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i4
  %2 = input "en" : i1
  %3 = input "rst" : i1
  %4 = const 0x5 : i4
  %5 = reg "q[3:0]" %0, %1 en %2 rst sync_en %3, %4 : i4
  output "q" %5
}
```

```expect
step 0: d=3 en=1 rst=0 -> q=x
step 1: d=7 en=0 rst=1 -> q=3
step 2: d=9 en=1 rst=1 -> q=3
step 3: d=1 en=0 rst=0 -> q=5
step 4: d=0 en=0 rst=0 -> q=5
```

A register with an asynchronous reset: the output shows the reset value in the step in which the reset is 1.

```sc.word
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i4
  %2 = input "rst" : i1
  %3 = const 0xc : i4
  %4 = reg "q[3:0]" %0, %1 rst async %2, %3 : i4
  output "q" %4
}
```

```expect
step 0: d=1 rst=0 -> q=x
step 1: d=2 rst=1 -> q=c
step 2: d=3 rst=0 -> q=c
step 3: d=4 rst=0 -> q=3
```

An asynchronous reset with an enable:

```sc.word
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i4
  %2 = input "en" : i1
  %3 = input "rst" : i1
  %4 = const 0x5 : i4
  %5 = reg "q[3:0]" %0, %1 en %2 rst async %3, %4 : i4
  output "q" %5
}
```

```expect
step 0: d=3 en=0 rst=1 -> q=5
step 1: d=7 en=1 rst=0 -> q=5
step 2: d=9 en=0 rst=0 -> q=7
step 3: d=1 en=1 rst=1 -> q=5
step 4: d=0 en=0 rst=0 -> q=5
```

A latch, transparent while the enable is 1:

```sc.word
sc.word 1
module "top" {
  %0 = input "en" : i1
  %1 = input "d" : i4
  %2 = latch "q[3:0]" %0, %1 : i4
  output "q" %2
}
```

```expect
step 0: en=0 d=3 -> q=x
step 1: en=1 d=5 -> q=5
step 2: en=0 d=9 -> q=5
step 3: en=1 d=a -> q=a
```

A clock gate that drives a register: the register takes its edge in a step only if `en` or `te` is 1 in that step.

```sc.word
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "en" : i1
  %2 = input "te" : i1
  %3 = input "d" : i4
  %4 = clock_gate "icg" %0, %1, %2 : i1
  %5 = reg "q[3:0]" %4, %3 : i4
  output "q" %5
}
```

```expect
step 0: en=1 te=0 d=3 -> q=x
step 1: en=0 te=0 d=5 -> q=3
step 2: en=0 te=1 d=7 -> q=3
step 3: en=0 te=0 d=9 -> q=7
```

An instance of a module. Each instance has its own state.

```sc.word
sc.word 1
module "adder" {
  %0 = input "x" : i8
  %1 = input "y" : i8
  %2 = add %0, %1 : i8
  %3 = sub %0, %1 : i8
  output "sum" %2
  output "diff" %3
}
module "top" {
  %0 = input "a" : i8
  %1 = input "b" : i8
  %2, %3 = inst "adder" "u0" (%0, %1) : i8, i8
  output "s" %2
  output "d" %3
}
```

```expect
step 0: a=0a b=03 -> s=0d d=07
step 1: a=00 b=01 -> s=01 d=ff
```

```sc.word
sc.word 1
module "stage" {
  %0 = input "clk" : i1
  %1 = input "d" : i4
  %2 = reg "q[3:0]" %0, %1 : i4
  output "q" %2
}
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i4
  %2 = inst "stage" "s0" (%0, %1) : i4
  %3 = inst "stage" "s1" (%0, %2) : i4
  output "q" %3
}
```

```expect
step 0: d=1 -> q=x
step 1: d=2 -> q=x
step 2: d=3 -> q=1
step 3: d=4 -> q=2
```

An instance of a library cell: the text gives no function, so the results are free.

```sc.word
sc.word 1
library "AND2_X1" {
  %0 = input "A" : i1
  %1 = input "B" : i1
  %2 = output "Y" %0, %1 : i1
}
library "DFF_X1" {
  %0 = input "D" : i1
  %1 = input "CK" : i1
  %2 = output "Q" : i1
}
module "top" {
  %0 = input "a" : i1
  %1 = input "b" : i1
  %2 = input "clk" : i1
  %3 = inst "AND2_X1" "u0" (%0, %1) : i1
  %4 = inst "DFF_X1" "u1" (%3, %2) : i1
  output "y" %3
  output "q" %4
}
```

```expect
step 0: a=1 b=1 -> y=x q=x
step 1: a=0 b=0 -> y=x q=x
```

Names of registers: a comma list, the first item most significant. The register holds the one-bit member `valid` of `ents[0]` above the five low bits of its member `tag`.

```sc.word
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i6
  %2 = reg "ents[0].valid,ents[0].tag[4:0]" %0, %1 : i6
  output "q" %2
}
```

```expect
step 0: d=2b -> q=xx
step 1: d=00 -> q=2b
```

Names with generate blocks: a named loop, and an unnamed if generate.

```sc.word
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i4
  %2 = input "e" : i1
  %3 = reg "g[0].c[3:0]" %0, %1 : i4
  %4 = reg "g[1].c[3:0]" %0, %3 : i4
  %5 = reg "genblk4.f" %0, %2 : i1
  output "a" %3
  output "b" %4
  output "f" %5
}
```

```expect
step 0: d=1 e=1 -> a=x b=x f=x
step 1: d=2 e=0 -> a=1 b=x f=1
step 2: d=3 e=1 -> a=2 b=1 f=0
step 3: d=4 e=0 -> a=3 b=2 f=1
```

Names with escapes. In the text form the string `"a\\,b[1:0]"` is the name `a\,b[1:0]`: one item, a vector of the escaped identifier `a,b`.

```sc.word
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "d" : i2
  %2 = reg "a\\,b[1:0]" %0, %1 : i2
  output "q" %2
}
```

```expect
step 0: d=1 -> q=x
step 1: d=2 -> q=1
```

Strings with every escape and a non-ASCII character, an ascending range, and two dimension selectors. The module name is `t"\é` and a control byte; the region name holds a newline and a delete byte.

```sc.word
sc.word 1
dp_region #0 "a\nb\x7f"
module "t\"\\é\x01" {
  %0 = input "clk" : i1
  %1 = input "d" : i4
  %2 = input "e" : i8
  %3 = reg "a[0:3]" %0, %1 : i4
  %4 = reg "m[1:0][3:0]" %0, %2 : i8
  %5 = not %2 : i8 #0 loc "f\"\\.sv" 1..2
  output "p" %3
  output "q" %4
  output "r" %5
}
```

```expect
step 0: d=1 e=a5 -> p=x q=xx r=5a
step 1: d=2 e=00 -> p=1 q=a5 r=ff
```

Arrays, with anchors on the two reads: `array_create`, `array_get` (an index past the end gives a free value, `x`), `array_inject` (an index past the end changes nothing), `bitcast` and a constant of array type. Element 0 is in the low bits:

```sc.word
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "i" : i2
  %3 = input "e" : i4
  %4 = array_create %0, %1 : !array<2 x i4>
  %5 = array_get %4, %2 : i4 anchor 1 high
  %6 = array_inject %4, %2, %3 : !array<2 x i4>
  %7 = bitcast %6 : i8
  %8 = const 0x4321 : !array<4 x i4>
  %9 = array_get %8, %2 : i4 anchor 2 pad 1
  output "g" %5
  output "bits" %7
  output "k" %9
}
```

```expect
step 0: a=3 b=7 i=1 e=9 -> g=7 bits=93 k=2
step 1: a=3 b=7 i=2 e=9 -> g=x bits=73 k=3
step 2: a=3 b=7 i=0 e=9 -> g=3 bits=79 k=1
```

`shiftx` reads bits of its operand from a computed start. It is the cell `$shiftx` of Yosys, `A >> B` with free fill and a result width of its own [@yosys-shiftx]; ours differs in three points: the free bits are `undef` (the evaluator prints them as `x`), the start is always unsigned, and the result may be wider than the operand. A start at or past the width of the operand gives a free bit (`x`):

```sc.word
sc.word 1
module "top" {
  %0 = input "a" : i8
  %1 = input "s" : i4
  %2 = shiftx %0, %1 : i1 anchor 1
  output "o" %2
}
```

```expect
step 0: a=a5 s=0 -> o=1
step 1: a=a5 s=1 -> o=0
step 2: a=a5 s=7 -> o=1
step 3: a=a5 s=9 -> o=x
```

`macc` is a sum of terms modulo 2^R. It is the cell `$macc_v2` of Yosys (a sum of terms, each a product of two factors or one value, with a sign and an extension [@yosys-docs]); ours adds a constant left shift to each term. The example has the result `a << 2 - a * b + sext(c)` in 8 bits, with `a` and `b` zero extended and `c` sign extended:

```sc.word
sc.word 1
module "top" {
  %0 = input "a" : i4
  %1 = input "b" : i4
  %2 = input "c" : i2
  %3 = macc add %0 zext shl 2, sub %0 mul %1 zext, add %2 sext : i8
  output "o" %3
}
```

```expect
step 0: a=3 b=5 c=2 -> o=fb
step 1: a=f b=f c=1 -> o=5c
step 2: a=0 b=0 c=3 -> o=ff
```

A memory of three rows with two write ports and a read port. The second write port is the later one and wins where both write a bit; a mask keeps the other bits of a row; a write at an address that is not below 3 writes nothing; a read at such an address is free (`x`):

```sc.word
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "wa" : i3
  %2 = input "we" : i1
  %3 = input "wd" : i4
  %4 = input "wm" : i4
  %5 = input "w2" : i1
  %6 = input "ra" : i3
  %7 = memory "m[0:2][3:0]" keep : !array<3 x i4>
  %8 = const 0xa : i4
  %9 = const 0x3 : i4
  write_port %7, %0, %1, %2, %3, %4 prio 0
  write_port %7, %0, %1, %5, %8, %9 prio 1
  %10 = read_port %7, %6 : i4
  output "r" %10
}
```

```expect
step 0: wa=0 we=1 wd=5 wm=f w2=0 ra=0 -> r=x
step 1: wa=1 we=1 wd=9 wm=f w2=1 ra=0 -> r=5
step 2: wa=0 we=1 wd=0 wm=c w2=0 ra=1 -> r=a
step 3: wa=0 we=0 wd=0 wm=0 w2=0 ra=0 -> r=1
step 4: wa=4 we=1 wd=f wm=f w2=0 ra=7 -> r=x
step 5: wa=0 we=0 wd=0 wm=0 w2=0 ra=0 -> r=1
```

A register of array type, read with a free index, and `freeze` of the free read (the evaluator gives a frozen free bit as not defined):

```sc.word
sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "v" : i4
  %2 = input "i" : i1
  %3 = reg "q[7:0]" %0, %4 : !array<2 x i4>
  %4 = array_inject %3, %2, %1 : !array<2 x i4>
  %5 = array_get %3, %2 : i4
  %6 = undef : i1
  %7 = array_get %3, %6 : i4
  %8 = freeze %7 : i4
  output "q" %5
  output "u" %7
  output "f" %8
}
```

```expect
step 0: v=5 i=0 -> q=x u=x f=x
step 1: v=6 i=0 -> q=5 u=x f=x
step 2: v=7 i=1 -> q=x u=x f=x
step 3: v=8 i=1 -> q=7 u=x f=x
```

## Construct table

One row per construct. The id is stable. A reader keeps an inventory with one row per id: supported, or refused with a code.

| Id | Construct | Section |
|---|---|---|
| `hdr` | the header `sc.word 1` | Role and version |
| `hdr.version` | a version other than 1 is refused | Role and version |
| `lex.string` | strings and their escapes | Lexical rules |
| `lex.hex` | hex constants | Lexical rules |
| `lex.dec` | decimal numbers | Lexical rules |
| `lex.value` | value names `%name` | Lexical rules |
| `layout` | the canonical spaces and lines | Lexical rules |
| `region` | `dp_region` lines and `#k` tags | Grammar |
| `anchor` | the `anchor` clause of a line | Grammar |
| `loc` | the `loc` clause of a line | Grammar |
| `module` | `module "name" { ... }` | Grammar |
| `library` | `library "cell" { ... }` | Instances |
| `type` | the type `iN` | Values, widths and signedness |
| `type.array` | the type `!array<N x iW>` | Values, widths and signedness |
| `op.input` | `input` | Ops |
| `op.output` | `output` of a module | Ops |
| `op.output.lib` | `output` of a library | Ops |
| `op.const` | `const` | Ops |
| `op.const.array` | `const` of an array type | Ops |
| `op.undef` | `undef` | Ops |
| `op.add` | `add` | Ops |
| `op.sub` | `sub` | Ops |
| `op.mul` | `mul` | Ops |
| `op.neg` | `neg` | Ops |
| `op.divu` | `divu` | Ops |
| `op.modu` | `modu` | Ops |
| `op.divs` | `divs` | Ops |
| `op.mods` | `mods` | Ops |
| `op.and` | `and` | Ops |
| `op.or` | `or` | Ops |
| `op.xor` | `xor` | Ops |
| `op.not` | `not` | Ops |
| `op.and_r` | `and_r` | Ops |
| `op.or_r` | `or_r` | Ops |
| `op.xor_r` | `xor_r` | Ops |
| `op.icmp.eq` | `icmp eq` | Ops |
| `op.icmp.ne` | `icmp ne` | Ops |
| `op.icmp.ult` | `icmp ult` | Ops |
| `op.icmp.ule` | `icmp ule` | Ops |
| `op.icmp.ugt` | `icmp ugt` | Ops |
| `op.icmp.uge` | `icmp uge` | Ops |
| `op.icmp.slt` | `icmp slt` | Ops |
| `op.icmp.sle` | `icmp sle` | Ops |
| `op.icmp.sgt` | `icmp sgt` | Ops |
| `op.icmp.sge` | `icmp sge` | Ops |
| `op.shl` | `shl` | Ops |
| `op.shru` | `shru` | Ops |
| `op.shrs` | `shrs` | Ops |
| `op.extract` | `extract` | Ops |
| `op.shiftx` | `shiftx` | Ops |
| `op.macc` | `macc` | Ops |
| `op.concat` | `concat` | Ops |
| `op.replicate` | `replicate` | Ops |
| `op.zext` | `zext` | Ops |
| `op.sext` | `sext` | Ops |
| `op.mux` | `mux` | Ops |
| `op.onehot_mux` | `onehot_mux` | Ops |
| `op.tristate` | `tristate` | Ops |
| `op.freeze` | `freeze` | Ops |
| `op.array_create` | `array_create` | Ops |
| `op.array_get` | `array_get` | Ops |
| `op.array_inject` | `array_inject` | Ops |
| `op.memory` | `memory` | Ops |
| `op.read_port` | `read_port` | Ops |
| `op.write_port` | `write_port` | Ops |
| `op.bitcast` | `bitcast` | Ops |
| `reg.plain` | `reg` with clock and data | State |
| `reg.en` | `reg` with an enable | State |
| `reg.sync` | `reg` with a synchronous reset | State |
| `reg.async` | `reg` with an asynchronous reset | State |
| `reg.en.sync` | `reg` with an enable and a synchronous reset | State |
| `reg.en.async` | `reg` with an enable and an asynchronous reset | State |
| `reg.en.sync_en` | `reg` with an enable and a synchronous reset under the enable | State |
| `latch` | `latch` | State |
| `clock_gate` | `clock_gate` | State |
| `clock.multi` | state outside the single clock rule | State |
| `inst.module` | `inst` of a module | Instances |
| `inst.library` | `inst` of a library module | Instances |
| `name.item` | one item of a register name | Names of registers |
| `name.list` | a comma list of items | Names of registers |
| `name.path` | pieces joined by `.` | Names of registers |
| `name.index` | a selector `[i]` | Names of registers |
| `name.range` | a selector `[i:j]`, either direction | Names of registers |
| `name.dims` | several selectors on the last piece | Names of registers |
| `name.escape` | a backslash in a name | Names of registers |
| `name.genblk` | generate block pieces | Names of registers |
