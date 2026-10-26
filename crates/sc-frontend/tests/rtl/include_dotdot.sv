// A header that includes another with `../`, which resolves inside the bundle: the second
// header defines the width.
`include "include_dotdot.a.svh"
module include_dotdot (
    input  logic [`DOT_WIDTH-1:0] a,
    output logic [`DOT_WIDTH-1:0] y
);
  assign y = ~a;
endmodule
