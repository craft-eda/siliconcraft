//! The construct table: how the frontend treats each construct of IEEE 1800-2023.
//!
//! The inventory `data/sv-inventory.tsv` lists the constructs of the standard with the clause
//! that defines each; `cargo xtask coverage` checks the table and the inventory against each
//! other. The slang exchange reports every construct outside its schema as a construct
//! record, and [`lookup`] classifies it.

use craft_api::coverage::Construct;

/// The inventory of constructs of the published reference.
pub const INVENTORY: &str = include_str!("../data/sv-inventory.tsv");

/// The versions of the published reference that the inventory cites.
pub const VERSIONS: &[&str] = &["1800-2023"];

/// One row per construct: supported, ignored with a note, or an error.
pub const CONSTRUCTS: &[Construct] = craft_api::construct_table! {
    Supported("lexical", "Whitespace and comments are skipped by the parser."; "white space");
    Supported("lexical", "Comments carry no logic."; "line comment", "block comment");
    Supported("lexical", "Names are resolved by the elaborator."; "simple identifier", "escaped identifier");
    Supported("lexical", "Keywords are classified in the context that uses them."; "keyword");
    Supported("lexical", "Operators are classified in context expression."; "operator token");
    Supported("lexical", "System names are classified in context system."; "system name");
    Supported("lexical", "Compiler directives are classified in context directive."; "compiler directive");
    Supported("lexical", "The attribute `keep` (also `keep = 1` and `keep = \"true\"`) on a variable, net or register is the flag `keep` of the register or latch it makes: no pass removes it, and the logic it needs stays. On a signal that no register or latch holds it has no effect, and the note `RTL0276` says so."; "attribute keep");
    Ignored("lexical", "Every other attribute, including full_case and parallel_case, is ignored so that the logic follows the RTL as simulated."; "attribute");
    Error("lexical", "Built-in methods act on strings, enums, arrays and classes, which are not in the exchange schema of version 1."; "built-in method call");
    Ignored("directive", "Resets directive state of the preprocessor; no effect on the logic."; "`resetall");
    Supported("directive", "Resolved by the preprocessor."; "`include", "`define", "`undef", "`undefineall");
    Supported("directive", "A macro call is expanded by the preprocessor."; "macro usage");
    Supported("directive", "Conditional compilation, resolved by the preprocessor."; "`ifdef", "`ifndef", "`else", "`elsif", "`endif");
    Ignored("directive", "Time units have no effect on the synthesised logic."; "`timescale");
    Supported("directive", "Sets the net type of implicit nets."; "`default_nettype");
    Error("directive", "An unconnected port reads as open; the exchange has no form for a pull value."; "`unconnected_drive", "`nounconnected_drive");
    Ignored("directive", "Marks cells for simulation; no effect on the logic."; "`celldefine", "`endcelldefine");
    Ignored("directive", "A pragma outside the standard ones has no effect on the logic."; "`pragma");
    Ignored("directive", "The reset and resetall pragmas restore pragma state; no effect on the logic."; "pragma reset", "pragma resetall");
    Ignored("directive", "Source line information has no effect on the logic."; "`line");
    Supported("directive", "Expanded by the preprocessor."; "`__FILE__", "`__LINE__");
    Supported("directive", "Selects the keyword set; resolved by the parser."; "`begin_keywords", "`end_keywords");
    Error("directive", "The content of a protected envelope is encrypted and cannot be read."; "pragma protect begin_protected");
    Error("directive", "A protect pragma that opens an envelope to encrypt needs an encryption tool."; "pragma protect begin");
    Error("directive", "The protect pragma directives need an encryption tool."; "pragma protect directive");
    Error("directive", "The protect pragma keywords need an encryption tool."; "pragma protect keyword");
    Supported("type", "2-state integral type; no x or z."; "bit", "byte", "shortint", "int", "longint");
    Supported("type", "4-state integral type; x reads become word.undef."; "logic", "reg", "integer");
    Supported("type", "The time type is a 64-bit unsigned 4-state integral type."; "time");
    Supported("type", "Signedness keyword of an integral type."; "signed", "unsigned");
    Error("type", "Real values are not in the Word IR."; "real", "shortreal", "realtime");
    Supported("type", "Void is the return type of a function with no value."; "void");
    Error("type", "Chandle holds a foreign pointer; simulation only."; "chandle");
    Error("type", "Class types are not in the exchange schema of version 1."; "class type");
    Error("type", "Strings are not in the exchange schema of version 1."; "string");
    Ignored("type", "A variable whose whole type is `string` holds no hardware state (IEEE 1800-2023 6.16), so it is dropped with the statements that only write it; a read of it as an operand is an error."; "string variable");
    Error("type", "Events are simulation only."; "event");
    Supported("type", "A typedef names a type; the elaborator resolves it."; "typedef");
    Supported("type", "An enum is an integral type with named constants."; "enum");
    Supported("type", "Packed structure, a vector of its members."; "packed struct");
    Supported("type", "Stored as one packed leaf per field, the first field in the lowest bits; a port is split into one port per field and connects leaf by leaf. A field select is a constant slice. A member with an initial assignment (IEEE 1800-2023 7.2.2, page 148) carries it in the exchange. An invalid index into an array of structs reads that value for the member and the default of its type for the others (Table 7-1, page 157), and a variable of the type that has no initial value of its own starts with the member values."; "unpacked struct");
    Supported("type", "Packed union with members of one width."; "packed union");
    Error("type", "Unpacked unions overlay storage; not in the exchange schema of version 1."; "unpacked union");
    Error("type", "Tagged unions are not in the exchange schema of version 1."; "tagged union");
    Supported("type", "Packed array of any depth."; "packed array");
    Supported("type", "Stored as one packed leaf per element, the left bound in the lowest bits; a port is split into one port per element and connects leaf by leaf. Storage above frontend.array_warn_bits is RTL0212 and above the Word IR width RTL0222."; "unpacked array");
    Supported("type", "Multidimensional packed arrays; an unpacked dimension is classified by the unpacked array row."; "multidimensional array");
    Error("type", "Dynamic arrays change size at run time."; "dynamic array");
    Error("type", "Associative arrays are simulation only."; "associative array");
    Error("type", "Queues change size at run time."; "queue");
    Supported("type", "The type operator names the type of an expression."; "type operator");
    Supported("type", "Type compatibility is checked by the elaborator."; "type compatibility");
    Supported("type", "Parameterized types are resolved by the elaborator."; "parameterized data type");
    Supported("type", "A net. Several tri-state drivers of the same bits are merged into one (RTL0247); any other second driver is RTL0202."; "wire");
    Supported("type", "A net lowered like a wire. A tri-state driver `assign y = en ? d : 'z;` is word.tristate."; "tri");
    Error("type", "Wired logic nets resolve several drivers by AND or OR; only wire, tri and uwire nets are lowered."; "wand", "triand", "wor", "trior");
    Error("type", "A charge-storing net is an analog effect."; "trireg");
    Error("type", "A pull value is a weak driver, and the Word IR has no strength."; "tri0", "tri1");
    Error("type", "Supply nets are constant drivers with a strength, which the Word IR has no form for."; "supply0", "supply1");
    Supported("type", "A net with a single driver, lowered like a wire."; "uwire");
    Error("type", "User-defined nettypes carry their own resolution function."; "nettype");
    Error("type", "Generic interconnect nets carry no data type until connected."; "interconnect");
    Error("type", "Charge strength keywords apply to trireg nets."; "small", "medium", "large");
    Error("type", "Drive strength is not in the Word IR."; "strong0", "strong1", "pull0", "pull1", "weak0", "weak1", "highz0", "highz1");
    Supported("declaration", "A variable declaration of a supported type."; "variable declaration");
    Supported("declaration", "The var keyword declares a variable with an implicit type."; "var");
    Supported("declaration", "A net declaration of a supported net type."; "net declaration");
    Supported("declaration", "A net declaration with an assignment is a net plus a continuous assignment."; "net declaration assignment");
    Supported("declaration", "Packed dimensions; an unpacked dimension is classified by the unpacked array row."; "vector declaration");
    Supported("declaration", "The scalared keyword is the default."; "scalared");
    Error("declaration", "The vectored keyword restricts bit access of nets."; "vectored");
    Supported("declaration", "Implicit nets are declared by the elaborator; the default net type is wire."; "implicit net");
    Supported("declaration", "The initial value of a procedural local is an assignment. A register ignores its initial value with RTL0215; an undriven variable reads it (RTL0203)."; "variable declaration assignment");
    Supported("declaration", "Value parameter with a default."; "parameter");
    Supported("declaration", "Local parameter."; "localparam");
    Supported("declaration", "A parameter or localparam with unpacked dimensions or an unpacked structure type (a table such as `localparam logic [7:0] LUT [4] = '{...}`) is a constant `pattern` of its elements (IEEE 1800-2023 6.20.2, page 127). A read with a constant index folds in the worker; a read with a computed index is a `mux` tree over the elements, as for a variable, and a table above frontend.array_warn_bits is RTL0250."; "unpacked parameter array");
    Supported("declaration", "Type parameter."; "type parameter");
    Error("declaration", "A specify parameter feeds specify blocks only, which carry timing and no logic; the exchange has no form for it."; "specparam");
    Error("declaration", "Const variables have no form in the exchange schema of version 1."; "const");
    Supported("declaration", "A subroutine declared automatic has fresh variables at each call."; "automatic");
    Error("declaration", "A static variable of a subroutine with an initial value, or of a structure type whose members have initial values (7.2.2): the value is set once, not at each call (IEEE 1800-2023 13.3.2). A static variable without one lowers with its subroutine, or is RTL0258 when a call reads it before writing it."; "static");
    Supported("expression", "Sized, unsized and based integer literals, with underscores."; "integer literal");
    Supported("expression", "Unbased unsized literals fill the width of the context; x becomes word.undef."; "unbased unsized literal");
    Supported("expression", "A literal with x bits lowers those bits to word.undef."; "literal with x bits");
    Supported("expression", "A z value is lowered only as the idle arm of a tri-state driver; any other z value is RTL0201."; "literal with z bits");
    Error("expression", "Real values are not in the Word IR."; "real literal");
    Error("expression", "A time literal is a real value; not in the Word IR."; "time literal");
    Error("expression", "A string literal with a packed type is its bit value (IEEE 1800-2023 5.9) and has no record; a string value is not in the exchange schema of version 1."; "string literal");
    Supported("expression", "An assignment pattern of an unpacked array or struct is the concatenation of its items in declaration order."; "structure literal");
    Supported("expression", "An assignment pattern of an unpacked array or struct is the concatenation of its items in declaration order."; "array literal");
    Supported("expression", "An assignment pattern of an unpacked array or struct is the concatenation of its items in declaration order."; "array assignment pattern");
    Supported("expression", "An assignment pattern of an unpacked array or struct is the concatenation of its items in declaration order."; "structure assignment pattern");
    Supported("expression", "The right side becomes the driver of the left side; an unpacked array or struct is assigned whole, by element or by field."; "=");
    Supported("expression", "Rewritten as the plain assignment of the operator."; "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", "<<<=", ">>>=");
    Supported("expression", "Rewritten as the assignment of x plus or minus one."; "++", "--");
    Supported("expression", "Binary and unary operators of the arithmetic group; signed and unsigned forms are separate ops."; "+", "-", "*", "/", "%", "unary +", "unary -");
    Supported("expression", "A non-constant exponent is lowered only as 2 ** e with an unsigned e (to shl); any other base is an error."; "**");
    Supported("expression", "Signed and unsigned compares are separate ops."; "<", "<=", ">", ">=");
    Supported("expression", "An x or z operand bit gives an undef result; only ==? masks bits."; "==", "!=");
    Error("expression", "Case equality compares x and z bits; simulation only, no 4-state data in the Word IR."; "===", "!==");
    Supported("expression", "Wildcard equality with a constant right side."; "==?", "!=?");
    Supported("expression", "Logical operators on the truth value of a vector."; "!", "&&", "||");
    Supported("expression", "Logical implication is lowered as not a or b; equivalence as not of xor."; "->", "<->");
    Supported("expression", "Bitwise operators."; "~", "&", "|", "^", "~^", "^~");
    Supported("expression", "Reduction operators."; "reduction &", "reduction |", "reduction ^", "reduction ~&", "reduction ~|", "reduction ~^", "reduction ^~");
    Supported("expression", "Logical and arithmetic shifts; signed and unsigned right shifts are separate ops."; "<<", ">>", "<<<", ">>>");
    Supported("expression", "Conditional operator becomes a mux."; "?:");
    Supported("expression", "Concatenation of packed values."; "concatenation");
    Supported("expression", "Replication with a constant count."; "replication");
    Error("expression", "Strings are not in the exchange schema of version 1."; "string concatenation", "string replication");
    Supported("expression", "Set membership: a wildcard compare per value, a range compare per range, unsigned or signed as the operands are. A bound `$` always holds, a range with a bound that has x or z bits is 0 where the other bound excludes the value and x elsewhere (our reading of 11.4.13 with 11.4.4 and 11.4.7), and a range with `lo > hi` is empty (IEEE 1800-2023 11.4.13). A tolerance range is a separate row."; "inside");
    Supported("expression", "A stream of packed operands and of nested streams (IEEE 1800-2023 11.4.14, pages 290 to 293). The stream is the concatenation of the operands, the first one in the most significant bits (11.4.14.1, pages 291 and 292). `>>` leaves it as it is, with any slice size. `<<` with a constant slice size, a number or a type, below its width cuts it into blocks from the right, the last (left-most) block may be shorter, and writes the blocks in reverse order with the bits of each block in order (11.4.14.2, page 292); a size of at least the width is no reorder. As a source it is widened with zero bits on the right to the width of its target, which slang checks to be at least as wide (11.4.14, page 291). As a target it unpacks the most significant bits of the source, the operands taking them in the order of the reordered stream, and a wider source gives up its right-most bits (11.4.14.3, pages 292 and 293); the unpack is the inverse of the pack, also when the slice size does not divide the width. An operand that is not packed is the record of its type (queue, dynamic array, string, class) or `stream of an unpacked value`."; "streaming concatenation");
    Error("expression", "A `with` clause selects a range of an unpacked array in a stream (IEEE 1800-2023 11.4.14.4, pages 293 and 294); a stream of unpacked arrays is not in the exchange schema of version 1."; "stream with clause");
    Error("expression", "An operand of a stream, a source that a stream unpacks, or the target that a stream packs into, is an unpacked array, structure or union (IEEE 1800-2023 11.4.14.1, pages 291 and 292): the storage of an unpacked value has the first element in the lowest bits, the stream the first element in the most significant bits, and the exchange has no form for the change."; "stream of an unpacked value");
    Error("expression", "Not lowered: a streaming concatenation is connected to an output port or an output argument that is wider than the stream. The standard allows it: the unpack takes the most significant bits of the value and drops the right-most ones (IEEE 1800-2023 11.4.14.3, pages 292 and 293). A connection has no variable for the dropped bits, so the exchange has no form for it."; "stream target narrower than its source");
    Error("expression", "A stream target has an operand that is a part select with a computed start (`v[s +: w]`) that the slice size cuts into runs (IEEE 1800-2023 11.4.14.2, page 292), and the part select is not of single bits of a descending range or its start has more than 62 bits. Not lowered, though the standard allows it: only single bits of a descending range with a start of at most 62 bits are written as one part select per run."; "stream operand cut inside a part select");
    Supported("expression", "Constant and variable bit select."; "bit select");
    Supported("expression", "Constant part select."; "part select");
    Supported("expression", "A slice `a[i:j]` of an unpacked array with constant bounds (IEEE 1800-2023 7.4.5): the elements are consecutive leaves, so a read inside the dimension is a constant slice of the array and a write is a write of those leaves. 7.4.5 defines only an invalid index; a slice that sticks out of the dimension is our reading, by analogy with 11.5.1 for packed vectors: an element outside reads the default value of its type (Table 7-1) and a write skips it, with the note `RTL0259` for a continuous target and `RTL0260` in a procedure."; "unpacked array slice");
    Error("expression", "An indexed slice `a[i +: n]` or `a[i -: n]` of an unpacked array is not in the exchange schema of version 1."; "unpacked array indexed slice");
    Supported("expression", "Indexed part select with a constant width."; "indexed part select +:", "indexed part select -:");
    Supported("expression", "Element select of a packed array, or of an unpacked array: a constant index is a slice and a computed index is a mux tree; an invalid index reads the default of the element type and writes nothing. A write with a computed index drives only the window of its longest static prefix, and a bit or part select with a computed start inside an element with a computed index lowers too. Selects above a select with a computed start are one window, clipped bit by bit at the value of every select below it."; "array element select");
    Supported("expression", "Member select of a packed structure, a bit range, or of an unpacked structure, a field."; "structure member select");
    Supported("expression", "Type cast, signedness cast and size cast."; "cast");
    Error("expression", "Tagged unions are not in the exchange schema of version 1."; "tagged union expression");
    Error("expression", "Min:typ:max delay expressions pick a value by tool option."; "min typ max expression");
    Error("expression", "The let construct has no form in the exchange schema of version 1."; "let call");
    Error("expression", "The unbounded value is for queues and constraints."; "unbounded constant");
    Error("expression", "Class objects are not in the exchange schema of version 1."; "null", "new");
    Error("expression", "The this handle is not in the exchange schema of version 1."; "this");
    Error("expression", "The super handle is not in the exchange schema of version 1."; "super");
    Error("expression", "Class scope is not in the exchange schema of version 1."; "class scope resolution");
    Error("expression", "Pattern matching works on tagged unions, which are not in the exchange schema of version 1."; "conditional expression with pattern");
    Supported("statement", "Blocking assignment."; "blocking assignment");
    Supported("statement", "Nonblocking assignment."; "nonblocking assignment");
    Ignored("statement", "An assignment to a string variable writes no hardware state, so it is dropped. It is dropped only when it has no event or repeat control (that would change the timing of the statements after it) and its value has no call of a user subroutine, assignment, increment or system function that may write its arguments (such as `$random(seed)`); any other assignment to a string variable is an error."; "string assignment");
    Error("statement", "Procedural continuous assignment is simulation only."; "procedural assign", "deassign");
    Error("statement", "Force and release override drivers in simulation only."; "force", "release");
    Supported("statement", "Sequential block."; "begin", "end");
    Supported("statement", "Block names."; "block name");
    Supported("statement", "Statement labels."; "statement label");
    Error("statement", "Parallel blocks are simulation only."; "fork", "join", "join_any", "join_none");
    Supported("statement", "Conditional statement."; "if");
    Supported("statement", "The else branch of a conditional statement."; "else");
    Supported("statement", "Unique if lowers to word.onehot_mux (parallel meaning, assumed)."; "unique if", "unique0 if");
    Supported("statement", "Priority if lowers to a priority mux."; "priority if");
    Supported("statement", "Case statement; an item with an x or z bit never matches two-state data."; "case", "endcase");
    Supported("statement", "casez treats z and ? bits of an item as do not care; casex treats x and z bits so."; "casez", "casex");
    Supported("statement", "Unique case lowers to word.onehot_mux (parallel meaning, assumed)."; "unique case", "unique0 case");
    Supported("statement", "Priority case lowers to a priority mux."; "priority case");
    Supported("statement", "The default item of a case statement."; "default");
    Supported("statement", "Set membership case: x and z bits of an item are do not care, as in ==?, and a value range `[lo:hi]` is a compare per bound, as in the inside operator. A bound `$` always holds; a range with a bound that has x or z bits never matches, because an item matches only on 1'b1 (IEEE 1800-2023 12.5.4)."; "case inside");
    Error("statement", "Pattern matching works on tagged unions, which are not in the exchange schema of version 1."; "matches", "case matches", "if matches");
    Supported("statement", "For loop; unrolled up to the unroll limit."; "for");
    Supported("statement", "Repeat loop; unrolled up to the unroll limit."; "repeat");
    Supported("statement", "Foreach loop over the unpacked and declared packed dimensions of an array (IEEE 1800-2023 12.7.3), unrolled up to the unroll limit; more loop variables than dimensions is RTL0236."; "foreach");
    Supported("statement", "While loop; unrolled up to the unroll limit."; "while");
    Supported("statement", "Do while loop; unrolled up to the unroll limit."; "do while");
    Error("statement", "A forever loop does not end; simulation only."; "forever");
    Supported("statement", "Break and continue inside an unrolled loop."; "break", "continue");
    Supported("statement", "Return from a function."; "return");
    Supported("statement", "Event control at the head of an always procedure."; "event control");
    Supported("statement", "Edge events on the clock and the asynchronous controls."; "posedge", "negedge");
    Supported("statement", "The edge keyword is read; the lowering reports it where the event is not a clock (RTL0219)."; "edge");
    Supported("statement", "Event list joined by or or a comma."; "event or");
    Supported("statement", "Implicit event list of @* and @(*)."; "implicit event list");
    Error("statement", "An iff condition on an event has no form in the exchange schema of version 1."; "iff");
    Error("statement", "Sequence events are simulation or assertion only."; "sequence event");
    Ignored("statement", "A delay has no effect on the synthesised logic."; "delay #");
    Ignored("statement", "An intra-assignment delay has no effect on the synthesised logic."; "intra-assignment delay");
    Error("statement", "Intra-assignment event and repeat controls are simulation only."; "intra-assignment event control", "intra-assignment repeat control");
    Error("statement", "Level-sensitive waits are simulation only."; "wait");
    Error("statement", "Wait on a sequence is simulation only."; "wait sequence");
    Error("statement", "Event ordering is simulation only."; "wait_order");
    Error("statement", "Process control is simulation only."; "wait fork", "disable fork");
    Error("statement", "Disable ends a named block or task from outside it; the lowering has no form for it."; "disable");
    Error("statement", "Fine-grain process control is simulation only."; "process class");
    Error("statement", "Named event triggers are simulation only."; "->", "->>");
    Supported("procedure", "General always procedure with an event control; infers registers or logic."; "always");
    Supported("procedure", "Combinational procedure."; "always_comb");
    Supported("procedure", "Sequential procedure; infers registers."; "always_ff");
    Supported("procedure", "Latched logic; a range not assigned on every path becomes a latch."; "always_latch");
    Ignored("procedure", "An initial procedure has no effect on the synthesised logic."; "initial");
    Ignored("procedure", "A final procedure runs at the end of simulation only."; "final");
    Supported("procedure", "Continuous assignment of a net."; "assign");
    Error("procedure", "Net aliasing joins nets in both directions; not in the Word IR."; "alias");
    Supported("subroutine", "Function, inlined at each call with fresh variables. A function that is not automatic is static (IEEE 1800-2023 13.4.2): it lowers the same way when each call writes its static variables before it reads them, else RTL0258."; "function", "endfunction");
    Supported("subroutine", "A task without timing controls is inlined like a function, static or automatic (IEEE 1800-2023 13.3.1); a timing control inside is classified on its own row."; "task", "endtask");
    Supported("subroutine", "Constant function calls are folded by the elaborator."; "constant function");
    Supported("subroutine", "Call with positional and named arguments."; "function call");
    Supported("subroutine", "Default argument values."; "default argument value");
    Error("subroutine", "Pass by reference makes the formal an alias of the actual; calls inline arguments by copy only."; "ref");
    Supported("subroutine", "Argument direction input."; "subroutine input");
    Supported("subroutine", "Argument direction output."; "subroutine output");
    Supported("subroutine", "Argument direction inout."; "subroutine inout");
    Supported("subroutine", "A function that returns void has no return value."; "void function");
    Error("subroutine", "Import and export of functions link to foreign code."; "import", "export");
    Error("subroutine", "Parameterized subroutines come from classes."; "parameterized subroutine");
    Ignored("system", "Simulation control has no effect on the synthesised logic."; "$finish", "$stop", "$exit");
    Ignored("system", "Display output has no effect on the synthesised logic."; "$display", "$displayb", "$displayh", "$displayo", "$write", "$writeb", "$writeh", "$writeo", "$strobe", "$strobeb", "$strobeh", "$strobeo", "$monitor", "$monitorb", "$monitorh", "$monitoro", "$monitoron", "$monitoroff");
    Ignored("system", "File output has no effect on the synthesised logic."; "$fdisplay", "$fdisplayb", "$fdisplayh", "$fdisplayo", "$fwrite", "$fwriteb", "$fwriteh", "$fwriteo", "$fstrobe", "$fstrobeb", "$fstrobeh", "$fstrobeo", "$fmonitor", "$fmonitorb", "$fmonitorh", "$fmonitoro");
    Ignored("system", "File handling has no effect on the synthesised logic."; "$fclose", "$fflush");
    Error("system", "Opening a file is simulation only."; "$fopen");
    Error("system", "A formatting task that writes a packed variable, or a formatting function whose string is used as a value, is not lowered: the Word IR carries no strings. A call that only writes a string variable is the row `string formatting`."; "$swrite", "$swriteb", "$swriteh", "$swriteo", "$sformat", "$sformatf");
    Error("system", "Reading from a file is simulation only."; "$fgetc", "$fgets", "$fscanf", "$sscanf", "$fread", "$ungetc");
    Error("system", "File positioning is simulation only."; "$fseek", "$ftell", "$rewind");
    Error("system", "File status is simulation only."; "$ferror", "$feof");
    Error("system", "Loading memory from a file is simulation only."; "$readmemb", "$readmemh");
    Error("system", "Writing memory to a file is simulation only."; "$writememb", "$writememh");
    Error("system", "Command line input is simulation only."; "$test$plusargs", "$value$plusargs");
    Ignored("system", "Waveform dumping has no effect on the synthesised logic."; "$dumpfile", "$dumpvars", "$dumpoff", "$dumpon", "$dumpall", "$dumplimit", "$dumpflush", "$dumpports", "$dumpportsoff", "$dumpportson", "$dumpportsall", "$dumpportslimit", "$dumpportsflush");
    Error("system", "Simulation time is not in the Word IR."; "$time", "$stime", "$realtime");
    Error("system", "Timescale queries return simulation time values."; "$timeunit", "$timeprecision");
    Ignored("system", "Output has no effect on the synthesised logic."; "$printtimescale", "$timeformat");
    Supported("system", "Signedness conversion; no change of bits."; "$signed", "$unsigned");
    Error("system", "Real conversion functions are not in the Word IR."; "$rtoi", "$itor", "$realtobits", "$bitstoreal", "$shortrealtobits", "$bitstoshortreal");
    Error("system", "The type name is a string."; "$typename");
    Supported("system", "Folded to a constant by the elaborator."; "$bits");
    Error("system", "The unbounded test is for queues and constraints."; "$isunbounded");
    Error("system", "Constant uses are folded by the elaborator; a call that slang cannot fold is this error."; "$dimensions", "$unpacked_dimensions", "$left", "$right", "$low", "$high", "$increment", "$size", "$clog2");
    Error("system", "Real math functions are not in the Word IR."; "$ln", "$log10", "$exp", "$sqrt", "$pow", "$floor", "$ceil", "$sin", "$cos", "$tan", "$asin", "$acos", "$atan", "$atan2", "$hypot", "$sinh", "$cosh", "$tanh", "$asinh", "$acosh", "$atanh");
    Supported("system", "Lowered as an adder tree of bits; $onehot and $onehot0 compare its sum."; "$countones", "$onehot", "$onehot0");
    Error("system", "Counting bits by value is not lowered."; "$countbits");
    Error("system", "Unknown and high-impedance tests need 4-state data, which the Word IR does not have."; "$isunknown");
    Ignored("system", "A formatting task whose target is a string variable writes no hardware state, so the call is dropped; a target that is a packed variable is an error."; "string formatting");
    Ignored("system", "Severity output has no effect on the synthesised logic."; "$info", "$warning", "$error", "$fatal");
    Ignored("system", "Assertions are ignored, so their control is too."; "$assertcontrol", "$asserton", "$assertoff", "$assertkill", "$assertpasson", "$assertpassoff", "$assertfailon", "$assertfailoff", "$assertnonvacuouson", "$assertvacuousoff");
    Error("system", "Sampled value functions are for assertions and read simulation values of the previous step."; "$sampled", "$rose", "$fell", "$stable", "$changed", "$past");
    Error("system", "Sampled value functions with a global clock are for assertions."; "$past_gclk", "$future_gclk", "$rising_gclk", "$falling_gclk", "$steady_gclk", "$changing_gclk", "$rose_gclk", "$fell_gclk", "$stable_gclk", "$changed_gclk");
    Error("system", "Inferred clock and disable functions are for assertions."; "$inferred_clock", "$inferred_disable");
    Error("system", "The global clock function belongs to clocking."; "$global_clock");
    Error("system", "Coverage functions are simulation only."; "$coverage_control", "$coverage_get_max", "$coverage_get", "$coverage_merge", "$coverage_save", "$get_coverage", "$set_coverage_db_name", "$load_coverage_db");
    Error("system", "Random numbers are simulation only."; "$random", "$urandom", "$urandom_range");
    Error("system", "Random distributions are simulation only."; "$dist_uniform", "$dist_normal", "$dist_exponential", "$dist_poisson", "$dist_chi_square", "$dist_t", "$dist_erlang");
    Error("system", "Stochastic queues are simulation only."; "$q_initialize", "$q_add", "$q_remove", "$q_full", "$q_exam");
    Error("system", "Programmable logic array tasks are simulation only."; "$async$and$array", "$async$nand$array", "$async$or$array", "$async$nor$array", "$sync$and$array", "$sync$nand$array", "$sync$or$array", "$sync$nor$array", "$async$and$plane", "$async$nand$plane", "$async$or$plane", "$async$nor$plane", "$sync$and$plane", "$sync$nand$plane", "$sync$or$plane", "$sync$nor$plane");
    Error("system", "Running a host command is simulation only."; "$system");
    Ignored("system", "Interactive and checkpoint control of the simulator has no effect on the synthesised logic."; "$input", "$key", "$nokey", "$list", "$log", "$nolog", "$scope", "$showscopes", "$showvars", "$save", "$restart", "$incsave", "$reset");
    Error("system", "A function of the simulator that returns simulation state is simulation only."; "$countdrivers", "$getpattern", "$scale", "$reset_count", "$reset_value");
    Error("system", "Loading memory from a file is simulation only."; "$sreadmemb", "$sreadmemh");
    Error("system", "Formatting into a string is simulation only; the name is a slang extension."; "$psprintf");
    Error("system", "A static assertion task is not in the standard; the name is slang's."; "$static_assert");
    Error("system", "A legacy simulator task that forces a value; simulation only."; "$deposit");
    Ignored("system", "Output has no effect on the synthesised logic."; "$stacktrace");
    Error("system", "Dynamic cast is simulation only."; "$cast");
    Ignored("system", "Delay annotation has no effect on the synthesised logic."; "$sdf_annotate");
    Supported("hierarchy", "Module definition."; "module", "macromodule", "endmodule");
    Supported("hierarchy", "A module that nothing instantiates becomes a top-level module."; "top-level module");
    Error("hierarchy", "Nested modules have no form in the exchange schema of version 1."; "nested module");
    Error("hierarchy", "Extern modules declare a module whose body comes later."; "extern module");
    Supported("hierarchy", "Non-ANSI port declarations."; "non-ANSI port list");
    Supported("hierarchy", "ANSI port list."; "ANSI port list");
    Supported("hierarchy", "Input port."; "input");
    Supported("hierarchy", "Output port."; "output");
    Supported("hierarchy", "An `inout` port is a pad wire: an `inout` port of the Word module, and a range of an entry of the attach list with the `inout` pins of the instances that the net is connected to. An `inout` pin of a black box is an `inout` pin of its library module, and an input pin of a black box on the net is a load of the wire. The wire is read and driven by no logic of the design; logic that does is an error (`RTL0272`, `RTL0273`)."; "inout");
    Error("hierarchy", "Reference ports pass a variable by reference."; "ref port");
    Supported("hierarchy", "Default value of an input port."; "default port value");
    Supported("hierarchy", "Parameter port list."; "parameter port list");
    Supported("hierarchy", "A module instance."; "module instance");
    Supported("hierarchy", "Ports connected by ordered list."; "ordered port connection");
    Supported("hierarchy", "Ports connected by name."; "named port connection");
    Supported("hierarchy", "A named port connection with an empty expression leaves the port open."; "empty named port connection");
    Supported("hierarchy", "Ports connected by implicit name."; "implicit named port connection");
    Supported("hierarchy", "Ports connected by a wildcard."; "wildcard port connection");
    Supported("hierarchy", "The elaborator expands an array of instances to one instance per element, each named like `u[0]`."; "instance array");
    Supported("hierarchy", "An interface port is flattened at the port boundary (IEEE 1800-2023 23.3.3.4, page 747; 25.4, page 785): the module gets one port for each signal of the modport, in the order of the modport and with its direction, named `<port>.<signal>` (`<port>[<i>].<signal>` for an element of an array port), and an instance connects each of them to the signal of the interface instance that is connected. Distinct interface ports of one module may connect to the same interface instance. The elements of an array connection go to the elements of an array port by position, left to right (23.3.3.5, page 748). A port whose modport is named neither in the declaration nor in the connection has signals that are inout or ref, with no one driving side (25.5, page 788), and is the error `RTL0417`; a generic port is `RTL0418`; one port that reaches the same signal twice is `RTL0419`."; "interface port connection");
    Supported("hierarchy", "An interface port declared with unpacked dimensions (`bus_if.m p[4]`) takes an array of interface instances, the elements of the connection going to the elements of the port by position, left to right (IEEE 1800-2023 23.3.3.5, page 748). The module gets the signals of the modport once for each element, named `<port>[<i>].<signal>`."; "interface port array");
    Supported("hierarchy", "An instance of a module that the RTL does not define is a call of a library module when its name is a cell of the loaded library set."; "library cell instance");
    Supported("hierarchy", "Parameter values assigned by ordered list."; "ordered parameter assignment");
    Supported("hierarchy", "Parameter values assigned by name."; "named parameter assignment");
    Error("hierarchy", "Defparam overrides a parameter from outside the instance."; "defparam");
    Error("hierarchy", "A name through an interface that is not one of the signals the module declares or has as ports, such as a signal of an interface that is itself in an interface. A name through an interface port or instance to a signal of the modport or of the instance is the signal itself (see `interface port connection`). A hierarchical name into another instance is the error `RTL0416` of the worker, not a construct record."; "hierarchical name");
    Error("hierarchy", "An upwards name reaches into an enclosing instance; the worker reports it as the error `RTL0416` (a read or a write), not as a construct record."; "upwards name reference");
    Supported("hierarchy", "The compilation unit scope."; "$unit");
    Error("hierarchy", "The root scope reaches into other modules; a name through it is the error `RTL0416` of the worker (a read or a write), not a construct record."; "$root");
    Error("hierarchy", "Bind adds code to instances from outside."; "bind");
    Ignored("hierarchy", "Time units have no effect on the synthesised logic."; "timeunit", "timeprecision");
    Supported("hierarchy", "Generate region."; "generate", "endgenerate");
    Supported("hierarchy", "Genvar of a loop generate."; "genvar");
    Supported("hierarchy", "Loop generate."; "loop generate");
    Supported("hierarchy", "Conditional generate with if."; "if generate");
    Supported("hierarchy", "Conditional generate with case."; "case generate");
    Supported("hierarchy", "Generate blocks and their names."; "generate block");
    Supported("hierarchy", "Package declaration."; "package", "endpackage");
    Supported("hierarchy", "Import of package items by name or wildcard."; "import");
    Supported("hierarchy", "Re-export of imported names."; "export");
    Supported("hierarchy", "Reference by package scope."; "package scope resolution");
    Error("hierarchy", "The built-in std package holds classes and process control."; "std package");
    Error("hierarchy", "Programs are for testbenches."; "program", "endprogram");
    Error("hierarchy", "Anonymous programs are for testbenches."; "anonymous program");
    Error("hierarchy", "Program control tasks are for testbenches."; "program control task");
    Error("hierarchy", "Configurations select modules by library, and the request has one library of sources."; "config", "endconfig");
    Error("hierarchy", "Part of a configuration."; "design", "default clause", "instance", "cell", "liblist", "use");
    Error("hierarchy", "The library map file is read by the tool, not the parser."; "library", "incdir", "library map");
    Supported("interface", "An interface instance is part of the module that declares it (IEEE 1800-2023 25.3, page 781): its variables and nets are variables of the module, named `<instance>.<signal>` (an element of an array `<instance>[<i>].<signal>`), its continuous assignments and procedures run in the module, and the ports of the interface, such as `clk`, are driven by their connections as the ports of a module are (25.4, page 785). A call of a task or function of the interface is an error, and so is an interface port of an interface (`RTL0420`) or an interface instance inside an interface (`RTL0421`)."; "interface", "endinterface", "interface instance", "port of an interface");
    Supported("interface", "An interface instantiated with unpacked dimensions (`ch[2] ()`, IEEE 1800-2023 25.3, page 782) is one interface instance for each element, named `ch[0]`, `ch[1]`, and its signals are variables named `ch[0].<signal>`."; "interface array");
    Supported("interface", "A modport lists the signals of an interface that a port reaches and gives each its direction (IEEE 1800-2023 25.5, page 786); the direction decides whether the flattened port is an input or an output. A `ref` or `inout` direction is an error as for a module port."; "modport");
    Supported("interface", "A modport named in the connection (`.p(i.m)`, IEEE 1800-2023 25.5.2, page 789) gives the signals and directions of a port that names no modport in its declaration. A port with neither is the error `RTL0417`."; "modport selection in a connection");
    Error("interface", "A signal of an interface that is `inout` (a modport port or a port of the interface itself) has no variable to flatten into the ports of the module."; "interface inout");
    Error("interface", "A modport expression names a port that is an expression of the interface (IEEE 1800-2023 25.5.4, page 790), not a signal, so it has no variable to flatten."; "modport expression");
    Error("interface", "A generic interface port (`interface p`, IEEE 1800-2023 25.3.3, page 784) takes any interface, so the signals of the port are not known from the declaration. The worker reports it as the error `RTL0418`, not as a construct record."; "generic interface port");
    Error("interface", "A call of a task or function of an interface (IEEE 1800-2023 25.7, page 793), also one that a modport imports or exports, is not lowered; a declaration that nothing calls is not an error."; "interface task or function");
    Supported("interface", "The parameters of an interface (IEEE 1800-2023 25.8, page 799) are elaborated by slang for each instance; two instances with different parameter values give different modules, because the width of a signal can differ. A parameter read through a port is a constant."; "parameterized interface");
    Error("interface", "Virtual interfaces are testbench handles."; "virtual interface");
    Error("interface", "A clocking block in a modport (IEEE 1800-2023 25.5.5, page 791) is simulation timing."; "clocking block in modport");
    Error("interface", "Extern forkjoin tasks share one task across modules; simulation only."; "extern forkjoin");
    Ignored("verification", "Immediate assertions have no effect on the synthesised logic."; "immediate assert", "immediate assume", "immediate cover");
    Ignored("verification", "Deferred assertions have no effect on the synthesised logic."; "deferred assert", "deferred assume", "deferred cover");
    Ignored("verification", "Concurrent assertions have no effect on the synthesised logic."; "assert property", "assume property", "cover property", "cover sequence");
    Ignored("verification", "Constraints for formal tools have no effect on the synthesised logic."; "restrict property");
    Ignored("verification", "A sequence declaration has no effect on the synthesised logic."; "sequence", "endsequence");
    Ignored("verification", "A property declaration has no effect on the synthesised logic."; "property", "endproperty");
    Ignored("verification", "Instances of properties are part of assertions."; "property instance");
    Ignored("verification", "Sequence repetition is part of assertions."; "cycle delay ##", "repetition [*]", "nonconsecutive repetition [=]", "goto repetition [->]");
    Ignored("verification", "Sequence operators are part of assertions."; "and", "or", "intersect", "first_match", "throughout", "within");
    Ignored("verification", "Property operators are part of assertions."; "not", "|->", "|=>", "implies", "iff", "followed-by #-#", "followed-by #=#", "nexttime", "s_nexttime", "always", "s_always", "until", "s_until", "until_with", "s_until_with", "eventually", "s_eventually");
    Ignored("verification", "Abort properties are part of assertions."; "accept_on", "reject_on", "sync_accept_on", "sync_reject_on");
    Ignored("verification", "Property operators are part of assertions."; "strong", "weak");
    Ignored("verification", "Part of assertions."; "disable iff");
    Ignored("verification", "Local variables of sequences are part of assertions."; "sequence local variable");
    Error("verification", "The expect statement blocks a process until a property holds; simulation only."; "expect");
    Error("verification", "Clocking blocks are for testbenches."; "clocking block", "clocking", "endclocking");
    Error("verification", "Default clocking is for testbenches."; "default clocking");
    Error("verification", "Global clocking is for testbenches."; "global clocking");
    Error("verification", "Cycle delays are for testbenches."; "cycle delay");
    Error("verification", "Synchronous drives are for testbenches."; "synchronous drive");
    Error("verification", "Semaphores are simulation only."; "semaphore");
    Error("verification", "Mailboxes are simulation only."; "mailbox");
    Error("verification", "Named events are simulation only."; "named event");
    Error("verification", "Checkers are verification only."; "checker", "endchecker", "checker instantiation", "checker variable");
    Error("verification", "Random variables are simulation only."; "rand", "randc");
    Error("verification", "Constraints are simulation only."; "constraint", "dist", "soft", "solve before");
    Error("verification", "Randomization is simulation only."; "randomize", "std randomize");
    Error("verification", "Randomization control is simulation only."; "rand_mode", "constraint_mode");
    Error("verification", "Randomization is simulation only."; "randcase", "randsequence");
    Error("verification", "Functional coverage is simulation only."; "covergroup", "endgroup", "coverpoint", "bins", "ignore_bins", "illegal_bins", "wildcard", "cross", "binsof", "option", "type_option", "coverage method", "sample");
    Ignored("verification", "Untyped formal arguments are part of assertions."; "untyped");
    Error("class", "Classes are not in the exchange schema of version 1."; "class", "endclass");
    Error("class", "Class objects are not in the exchange schema of version 1."; "object");
    Error("class", "Class properties are not in the exchange schema of version 1."; "class property");
    Error("class", "Class methods are not in the exchange schema of version 1."; "class method");
    Error("class", "Class constructors are not in the exchange schema of version 1."; "new");
    Error("class", "Typed constructor calls are not in the exchange schema of version 1."; "typed constructor call");
    Error("class", "Static class properties are not in the exchange schema of version 1."; "static class property");
    Error("class", "Static class methods are not in the exchange schema of version 1."; "static class method");
    Error("class", "The this handle is not in the exchange schema of version 1."; "this");
    Error("class", "Object copying is not in the exchange schema of version 1."; "object copy");
    Error("class", "Inheritance is not in the exchange schema of version 1."; "extends");
    Error("class", "Overridden members are not in the exchange schema of version 1."; "overridden member");
    Error("class", "The super handle is not in the exchange schema of version 1."; "super");
    Error("class", "Class casting is not in the exchange schema of version 1."; "class cast");
    Error("class", "Chained constructors are not in the exchange schema of version 1."; "chained constructor");
    Error("class", "Data hiding is not in the exchange schema of version 1."; "local", "protected");
    Error("class", "Constant class properties are not in the exchange schema of version 1."; "constant class property");
    Error("class", "Virtual methods are not in the exchange schema of version 1."; "virtual method");
    Error("class", "Abstract classes are not in the exchange schema of version 1."; "virtual class", "pure virtual");
    Error("class", "Polymorphism is not in the exchange schema of version 1."; "polymorphism");
    Error("class", "Class scope is not in the exchange schema of version 1."; "class scope operator");
    Error("class", "Out-of-block declarations are not in the exchange schema of version 1."; "extern method");
    Error("class", "Parameterized classes are not in the exchange schema of version 1."; "parameterized class");
    Error("class", "Interface classes are not in the exchange schema of version 1."; "interface class", "implements");
    Error("class", "Typedef class is not in the exchange schema of version 1."; "typedef class");
    Error("class", "Weak references are not in the exchange schema of version 1."; "weak reference");
    Error("class", "Memory management of objects is not in the exchange schema of version 1."; "garbage collection");
    Error("class", "Classes and structures differ in handle semantics; classes are not in the exchange schema of version 1."; "class handle assignment");
    Error("gate", "Gate-level primitives have no form in the exchange schema of version 1."; "and", "nand", "nor", "or", "xor", "xnor", "buf", "not");
    Error("gate", "Three-state gates have no form in the exchange schema of version 1; a tri-state driver is written as a continuous assignment."; "bufif0", "bufif1", "notif0", "notif1");
    Error("gate", "MOS switches are transistor level."; "nmos", "pmos", "rnmos", "rpmos");
    Error("gate", "Bidirectional pass switches are transistor level."; "tran", "rtran", "tranif0", "tranif1", "rtranif0", "rtranif1");
    Error("gate", "CMOS switches are transistor level."; "cmos", "rcmos");
    Error("gate", "A pull source is a weak driver, and the Word IR has no strength."; "pullup", "pulldown");
    Error("gate", "Drive strength is not in the Word IR."; "gate drive strength");
    Error("gate", "Gate delays belong to primitive instances, which have no form in the exchange schema of version 1."; "gate delay");
    Error("gate", "Arrays of primitive instances have no form in the exchange schema of version 1."; "gate instance array");
    Error("gate", "A primitive instance has no form in the exchange schema of version 1."; "primitive instance");
    Error("gate", "User-defined primitives have no form in the exchange schema of version 1."; "primitive", "endprimitive");
    Error("gate", "The state table of a user-defined primitive."; "table", "endtable");
    Error("gate", "Combinational user-defined primitives have no form in the exchange schema of version 1."; "combinational udp");
    Error("gate", "Level-sensitive sequential user-defined primitives have no form in the exchange schema of version 1."; "level-sensitive sequential udp");
    Error("gate", "Edge-sensitive sequential user-defined primitives have no form in the exchange schema of version 1."; "edge-sensitive sequential udp");
    Error("gate", "The initial statement of a sequential user-defined primitive."; "udp initial statement");
    Error("gate", "User-defined primitive instances have no form in the exchange schema of version 1."; "udp instance");
    Ignored("specify", "Specify blocks have no effect on the synthesised logic."; "specify", "endspecify");
    Ignored("specify", "Module paths have no effect on the synthesised logic."; "simple module path", "parallel path =>", "full path *>", "edge-sensitive path", "state-dependent path", "ifnone", "path polarity");
    Ignored("specify", "Path delays have no effect on the synthesised logic."; "path delay");
    Ignored("specify", "Pulse control has no effect on the synthesised logic."; "pulsestyle_onevent", "pulsestyle_ondetect", "showcancelled", "noshowcancelled");
    Ignored("specify", "Pulse limit control has no effect on the synthesised logic."; "pulse limit");
    Ignored("specify", "Timing checks have no effect on the synthesised logic."; "$setup", "$hold", "$setuphold", "$removal", "$recovery", "$recrem", "$skew", "$timeskew", "$fullskew", "$width", "$period", "$nochange", "edge control specifier", "notifier", "conditioned event");
    Error("dpi", "Imported functions link to foreign code."; "import \"DPI-C\" function", "import \"DPI-C\" task");
    Error("dpi", "Exported functions link to foreign code."; "export \"DPI-C\" function");
    Error("dpi", "Exported tasks link to foreign code."; "export \"DPI-C\" task");
    Error("dpi", "Pure imported functions link to foreign code."; "pure");
    Error("dpi", "Context imported tasks and functions link to foreign code."; "context");
    Error("dpi", "Open arrays are arguments of foreign code."; "open array");
    Error("dpi", "Disabling imported tasks links to foreign code."; "disable dpi task");
    Error("type", "The initial value of a field of an unpacked structure (`struct { int a = 1; }`) that slang cannot evaluate to a value (it is not constant, and slang reports the error): the type is not in the exchange, because a type that drops the value would change the meaning. Also the result or an output argument of a subroutine whose type has such members: it would start with them, and a subroutine variable has no initial value in the exchange."; "struct field initial value");
    Error("expression", "The value of an assignment, `++` or `--` is used inside a larger expression, as in `y = x++;`. The exchange holds an assignment as a statement only, and the order of a read and a write in one expression is not lowered."; "increment or assignment used as a value");
    Error("expression", "Concatenation of unpacked arrays (an unpacked array concatenation) is not in the exchange schema of version 1."; "unpacked concatenation");
    Error("expression", "A cast of an unpacked array or structure, or an implicit conversion between two unpacked types, is a bit-stream cast, which is not in the exchange schema of version 1."; "cast of an unpacked value");
    Error("expression", "A tolerance range `[a +/- b]` or `[a +%- b]` in inside or in case inside is not in the exchange schema of version 1. The clause defines the bounds through type casts of the tolerance, a real product for `+%-` that truncates, and a swap of the bounds, so it is not a plain compare."; "tolerance range in inside");
    Error("type", "Real values are not in the Word IR, also as an element of an unpacked array or a field of an unpacked structure."; "real type in an aggregate");
    Error("statement", "An event control in the middle of a body (`always @(a) begin @(b); ... end`) waits for a second event, which is simulation behaviour."; "event control inside an always body");
    Error("hierarchy", "A port whose expression joins several internal ports, as in `.p({a, b})`, has no single variable and is not in the exchange schema of version 1."; "port with several internal ports");
    Error("hierarchy", "A port whose internal side names no single variable or net, as in the explicit ports `.p()` and `.p(a[3:0])`, has no variable to connect and is not in the exchange schema of version 1."; "port without an internal symbol");
};

/// Finds the row for `name` inside `context`.
#[must_use]
pub fn lookup(context: &str, name: &str) -> Option<&'static Construct> {
    CONSTRUCTS
        .iter()
        .find(|c| c.context == context && c.name == name)
}

#[cfg(test)]
mod tests {
    use craft_api::coverage::Support;

    use super::*;

    /// The data lines of the inventory as `(name, context, version, reference)`.
    fn items() -> Vec<(&'static str, &'static str, &'static str, &'static str)> {
        INVENTORY
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("name\t"))
            .map(|l| {
                let f: Vec<&str> = l.split('\t').collect();
                assert_eq!(f.len(), 5, "{l}");
                (f[0], f[1], f[2], f[3])
            })
            .collect()
    }

    #[test]
    fn the_attribute_keep_is_supported_and_every_other_attribute_is_ignored() {
        let support = |name: &str| {
            CONSTRUCTS
                .iter()
                .find(|c| c.name == name)
                .unwrap_or_else(|| panic!("no row `{name}`"))
                .support
        };
        assert_eq!(support("attribute keep"), Support::Supported);
        assert_eq!(support("attribute"), Support::Ignored);
        assert!(items().iter().any(|i| i.0 == "attribute keep"));
    }

    #[test]
    fn no_ignored_expression_rows() {
        assert!(CONSTRUCTS.iter().any(|c| c.context == "expression"));
        for c in CONSTRUCTS {
            assert!(
                !(c.context == "expression" && c.support == Support::Ignored),
                "{} is Ignored in expression",
                c.name
            );
        }
    }

    #[test]
    fn inventory_cites_clauses_only() {
        assert!(items().len() > 700);
        for (name, ctx, version, reference) in items() {
            if version == "extra" {
                // A name that slang accepts and the standard does not define: the reference
                // says why.
                assert!(reference.contains("not in IEEE 1800-2023"), "{ctx} {name}");
                continue;
            }
            assert!(VERSIONS.contains(&version), "{ctx} {name}: {version}");
            let clause = reference
                .strip_prefix("1800-2023 ")
                .unwrap_or_else(|| panic!("{ctx} {name}: {reference}"));
            let ok = clause
                .chars()
                .next()
                .is_some_and(|c| matches!(c, '0'..='9' | 'A'..='H'))
                && clause
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '.' || ('A'..='H').contains(&c))
                && !clause.ends_with('.');
            assert!(ok, "{ctx} {name}: {reference}");
        }
    }

    #[test]
    fn inventory_has_every_clause() {
        let top: std::collections::BTreeSet<u32> = items()
            .iter()
            .filter_map(|i| i.3.strip_prefix("1800-2023 "))
            .filter_map(|c| c.split('.').next()?.parse().ok())
            .collect();
        for clause in (5..=31).chain(33..=35) {
            assert!(top.contains(&clause), "clause {clause} is not cited");
        }
    }

    #[test]
    fn context_name_pairs_are_unique() {
        let mut rows = std::collections::BTreeSet::new();
        for c in CONSTRUCTS {
            assert!(rows.insert((c.context, c.name)), "{} {}", c.context, c.name);
        }
        let mut entries = std::collections::BTreeSet::new();
        for (name, ctx, _, _) in items() {
            assert!(entries.insert((ctx, name)), "{ctx} {name}");
        }
    }

    #[test]
    fn lookup_finds_rows_by_context() {
        let c = lookup("expression", "===").expect("row");
        assert_eq!(c.support, Support::Error);
        assert!(c.note.contains("simulation"));
        assert_eq!(lookup("statement", "initial"), None);
        assert_eq!(
            lookup("procedure", "initial").map(|c| c.support),
            Some(Support::Ignored)
        );
    }

    #[test]
    fn every_context_is_listed_and_notes_are_given() {
        const CONTEXTS: [&str; 16] = [
            "lexical",
            "directive",
            "type",
            "declaration",
            "expression",
            "statement",
            "procedure",
            "subroutine",
            "system",
            "hierarchy",
            "interface",
            "verification",
            "class",
            "gate",
            "specify",
            "dpi",
        ];
        for c in CONSTRUCTS {
            assert!(CONTEXTS.contains(&c.context), "{} {}", c.context, c.name);
            assert!(!c.note.is_empty(), "{} {} has no note", c.context, c.name);
        }
        for ctx in CONTEXTS {
            assert!(
                CONSTRUCTS.iter().any(|c| c.context == ctx),
                "{ctx} has no row"
            );
        }
    }
}
