// The child of `hier_ref_ignored`.
module hier_ref_ignored_leaf (
    input  logic clk,
    input  logic d,
    output logic o
);
  logic q;
  always_ff @(posedge clk) q <= d;
  assign o = q;
endmodule
