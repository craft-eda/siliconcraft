// The callee of hier_uniquify: one module per distinct parameter value.
module leaf #(
    parameter int W = 2
) (
    input  logic [W-1:0] d,
    output logic [W-1:0] q
);
  assign q = d + 1'b1;
endmodule
