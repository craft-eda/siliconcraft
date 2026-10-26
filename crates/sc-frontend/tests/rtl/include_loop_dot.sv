// A header that includes itself with `./`.
`include "include_loop_dot.a.svh"
module include_loop_dot (
    input  logic a,
    output logic y
);
  assign y = a;
endmodule
