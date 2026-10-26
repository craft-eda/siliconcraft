// A chain of 12 headers, each one included as `../inc/<next>`: every level is a miss that
// needs one more parse. The worker follows 8 levels and reports the rest as
// `IncludeChainTooDeep` at once, instead of parsing once per level.
`include "include_chain_deep.h00.svh"
module include_chain_deep (
    input  logic a,
    output logic y
);
  assign y = a;
endmodule
