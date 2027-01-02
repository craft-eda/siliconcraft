//! The construct table of the VCD reader and the inventory of the reference.
//!
//! The inventory (`data/vcd-inventory.tsv`) lists the constructs of IEEE Std 1364-2005 clause 18
//! (value change dump files): the declaration and simulation commands, the value forms, the type
//! words and the lexical rules. Its clause numbers come from the published structure of the
//! clause and are not checked against the text, which the repository does not hold, and it has
//! no pages. `cargo xtask coverage` checks the table against the inventory, and a test of this
//! crate reads one small file for every row.
//!
//! A supported construct is read and used. An ignored construct is read and not counted, with a
//! note or warning that names it (the rows say which code). An error construct is rejected with
//! its code. A form that clause 18 does not have, or does not show, and the reader handles is a
//! row with the version `extra` and the reason.
//!
//! The reader is for the four state VCD. The FST path (`fst`) has no inventory.
//!
//! A context is the enclosing construct: `declaration`, `simulation`, `scalar value`, `vector
//! value`, `var type`, `var command`, `scope command`, `upscope command`, `timescale command`, `extended VCD` or `lexical`.

use craft_api::construct_table;
use craft_api::coverage::Construct;

/// The versions of the reference that inventory entries cite.
pub const VERSIONS: &[&str] = &["ieee1364-2005"];

/// How the reader treats each construct.
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("declaration", "read; the text of a comment, a date and a version is skipped";
        "$comment", "$date", "$version");
    Supported("declaration", "the end of the header; the body follows on the same line or the next";
        "$enddefinitions");
    Supported("declaration", "a scope of the hierarchy, nested to 256 levels (WAV0141)";
        "$scope");
    Supported("declaration", "closes the innermost scope; with no open scope it is WAV0128";
        "$upscope");
    Supported("declaration", "the time scale; read once, a second one is WAV0129";
        "$timescale");
    Supported("declaration", "a variable: type, size, identifier code, reference and an optional index";
        "$var");
    Supported("simulation", "the time of the changes that follow";
        "time stamp #t");
    Supported("simulation", "read as comment: skipped until `$end`";
        "$comment");
    Supported("simulation", "the values of all variables at the time; read as changes";
        "$dumpvars", "$dumpall", "$dumpon");
    Supported("simulation", "dumping stops and every variable is listed as X; the values are not read and the period is unset time, with a note on the periods (WAV0139)";
        "$dumpoff");
    Supported("simulation", "changes before the first time stamp are at time 0";
        "value change before the first time stamp");
    Error("simulation", "a `#` word that is no unsigned decimal integer of 64 bits is WAV0134";
        "time stamp that is no unsigned decimal integer");
    Error("simulation", "a stamp below an earlier one is WAV0137, equal stamps are read";
        "time stamp below an earlier one");
    Error("simulation", "a `$end` with no command is WAV0132";
        "$end without a command");
    Error("simulation", "a `$` word that is no command is WAV0132";
        "unknown command");
    Error("simulation", "a declaration command after `$enddefinitions` is WAV0132";
        "declaration command in the body");
    Error("simulation", "the file ends before the `$end` of a command is WAV0133";
        "command not closed");
    Supported("scalar value", "a value and its identifier code in one word";
        "0", "1", "x", "X", "z", "Z");
    Supported("scalar value", "a one bit value for a vector is extended on the left";
        "scalar value for a vector variable");
    Error("scalar value", "a word that starts with another character is WAV0135";
        "word that is no value change");
    Error("scalar value", "a value with no code is WAV0135";
        "value without identifier code");
    Supported("vector value", "binary digits and the code in the next word, whatever the code looks like";
        "b", "B");
    Ignored("vector value", "a real value is skipped; its variable is noted (WAV0108)";
        "r", "R");
    Ignored("vector value", "a string value of SystemVerilog dumps is skipped; its variable is noted (WAV0109)";
        "s", "S");
    Supported("vector value", "a value with fewer digits than the size is extended on the left: 0 and 1 with 0, x with x, z with z";
        "vector value shorter than its variable");
    Error("vector value", "more digits than the size is WAV0136";
        "vector value longer than its variable");
    Error("vector value", "a digit outside 0, 1, x, X, z, Z is WAV0135";
        "digit outside 0, 1, x, X, z and Z");
    Error("vector value", "a value for a variable of another kind is WAV0135";
        "value of another kind than its variable");
    Ignored("vector value", "value changes with a code that no `$var` declares are counted and named, not read (WAV0138)";
        "identifier code that no variable declares");
    Supported("var type", "a bit vector of its size";
        "integer", "parameter", "reg", "supply0", "supply1", "time", "tri", "triand", "trior", "trireg", "tri0", "tri1", "wand", "wire", "wor");
    Ignored("var type", "a real is not counted; the variable is noted (WAV0108)";
        "real", "realtime");
    Ignored("var type", "an event has no value; the variable is noted (WAV0110)";
        "event");
    Supported("var type", "a type word of SystemVerilog dumps, read as a bit vector with a note (WAV0131)";
        "logic", "bit", "int", "shortint", "longint", "byte", "enum");
    Ignored("var type", "a string or short real of SystemVerilog dumps is not counted (WAV0109, WAV0108) and noted (WAV0131)";
        "string", "shortreal");
    Error("var type", "any other word is WAV0127";
        "other type word");
    Supported("var command", "a decimal number from 1 to 1048576";
        "size");
    Error("var command", "size 0, text or a size that does not fit is WAV0126; above 1048576 is WAV0141";
        "size that is not from 1 to 1048576");
    Supported("var command", "characters from `!` to `~`";
        "identifier code");
    Error("var command", "a character outside that range is WAV0126";
        "identifier code with a character outside ! to ~");
    Supported("var command", "the name, kept as the file spells it";
        "identifier");
    Supported("var command", "the index after the name; the bits are numbered from it when it has the width of the variable";
        "bit select index", "msb and lsb index");
    Supported("var command", "an index in the word of the name (`cnt[3:0]`) is split off like the index field when it has the width of the variable (a note WAV0112 when the width does not match)";
        "index joined to the name");
    Supported("var command", "two variables with one code are aliases of one signal; their bits count against the limit of 268435456 like those of any variable (WAV0141)";
        "alias");
    Error("var command", "aliases of another size or kind are WAV0143";
        "alias of another size or kind");
    Error("var command", "a field count other than 4 or 5 is WAV0126";
        "field count");
    Supported("scope command", "scope types of clause 18";
        "begin", "fork", "function", "module", "task");
    Supported("scope command", "a scope type of SystemVerilog dumps, read as a scope with a note (WAV0131)";
        "struct", "union", "class", "interface", "package", "program");
    Error("scope command", "any other type, or a missing type or name, is WAV0128";
        "other type word");
    Error("scope command", "scopes nested deeper than 256 are WAV0141";
        "nesting above 256");
    Error("upscope command", "a `$upscope` with no open scope is WAV0128";
        "without an open scope");
    Supported("scope command", "a scope still open at `$enddefinitions` is accepted: the variables after it stay in it";
        "scope open at $enddefinitions");
    Supported("timescale command", "the number before the unit";
        "1", "10", "100");
    Supported("timescale command", "the unit";
        "s", "ms", "us", "ns", "ps", "fs");
    Ignored("timescale command", "a number that is not 1, 10 or 100 leaves the times in ticks (WAV0130)";
        "other number");
    Ignored("timescale command", "a unit that is not listed leaves the times in ticks (WAV0107)";
        "other unit");
    Ignored("timescale command", "a file with none leaves the times in ticks (WAV0106)";
        "missing $timescale");
    Ignored("timescale command", "a second `$timescale` is ignored (WAV0129)";
        "second $timescale");
    Supported("timescale command", "`10ps` in one word is read as `10 ps`";
        "number and unit in one word");
    Error("extended VCD", "extended VCD is not read (WAV0140)";
        "$dumpports", "$dumpportsoff", "$dumpportson", "$dumpportsall", "$vcdclose", "port value", "$var port");
    Supported("lexical", "words are separated by space, tab, line feed, carriage return, vertical tab and form feed";
        "white space");
    Error("lexical", "a name of a `$var` (WAV0126) or a `$scope` (WAV0128) that is not UTF-8 is an error, never read as another name";
        "name that is not UTF-8");
    Error("lexical", "a word longer than the read window of 1 MiB is WAV0141";
        "word longer than the read window");
    Error("lexical", "the list of errors stops at 16 with WAV0144";
        "more than 16 errors");
    Error("lexical", "a word in the header that is no command is WAV0132";
        "text outside a command in the header");
    Error("lexical", "a simulation command in the header is WAV0132";
        "simulation command in the header");
    Supported("lexical", "values may follow `$enddefinitions $end` on its line";
        "values after $enddefinitions on its line");
};

/// The inventory of the reference, one construct per line.
pub const INVENTORY: &str = include_str!("../data/vcd-inventory.tsv");
