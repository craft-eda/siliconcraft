// A drive strength on a continuous assignment.
module tristate_strength (
    input  logic       en,
    input  logic [3:0] a,
    output wire  [3:0] w
);
  assign (strong1, weak0) w = en ? a : 'z;
endmodule
