// A header that includes itself with `../`: every step spells the path longer. slang stops at
// its include depth limit and says so.
`include "include_loop_dotdot.a.svh"
module include_loop_dotdot (
    input  logic a,
    output logic y
);
  assign y = a;
endmodule
