// A concatenation with elements that computed indices place, in a clocked block (10.4.2): the
// indices read the values before the edge, also those of variables the statement writes.
module comb_dyn_concat_ff (
    input  logic       clk,
    input  logic [1:0] a,
    input  logic [5:0] d,
    output logic [1:0] i,
    output logic [3:0][3:0] m
);
  always_ff @(posedge clk) {i, m[i ^ a]} <= d;
endmodule
