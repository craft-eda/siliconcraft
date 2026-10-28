// The child of `hier_ref_down`: `q` is a register that its parent reads by a hierarchical name.
module hier_ref_down_leaf (
    input  logic clk,
    input  logic d,
    output logic o
);
  logic q;
  always_ff @(posedge clk) q <= d;
  assign o = q;
endmodule
