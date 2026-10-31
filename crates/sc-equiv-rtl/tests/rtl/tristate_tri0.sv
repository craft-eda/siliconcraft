// A net with a pull-down.
module tristate_tri0 (
    input  logic       en,
    input  logic [3:0] a,
    output tri0  [3:0] w
);
  assign w = en ? a : 'z;
endmodule
