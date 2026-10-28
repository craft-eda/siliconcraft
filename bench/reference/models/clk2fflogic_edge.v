// Map of the `$eqx` cells that `clk2fflogic` adds for clock edges (`sec-gold.ys`, and the clock
// gate model check). clk2fflogic compares {previous clock, clock} with the constant 2'b01 (rising
// edge) or 2'b10 (falling edge) using `$eqx`. The Yosys pass `xprop` encodes `$eqx` as a test of
// exact equality that is always defined, so an x clock counts as "no edge". This map writes the
// same test as bitwise equality, which `xprop` carries as x: an edge that may or may not have
// happened is x, and a flop takes x unless its data equals its state.
(* techmap_celltype = "$eqx" *)
module sc_edge_eqx (
    A,
    B,
    Y
);
  parameter A_SIGNED = 0;
  parameter B_SIGNED = 0;
  parameter A_WIDTH = 1;
  parameter B_WIDTH = 1;
  parameter Y_WIDTH = 1;
  input [A_WIDTH-1:0] A;
  input [B_WIDTH-1:0] B;
  output [Y_WIDTH-1:0] Y;
  assign Y = &(A ~^ B);
endmodule
