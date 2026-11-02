// A three-state driver and a plain driver of one net.
module tristate_plain (
    input  logic       en,
    input  logic [3:0] a,
    input  logic [3:0] b,
    output wire  [3:0] w
);
  assign w = en ? a : 'z;
  assign w = b;
endmodule
