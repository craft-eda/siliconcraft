// The index of a write is read at its place in the block (IEEE 1800-2023 10.4.1).
module comb_index (output logic [3:0] v, w);
  logic [1:0] i, j;
  always_comb begin
    i = 2'd0;
    v = 4'd0;
    v[i] = 1'b1;
    i = 2'd3;
  end
  // compound: one view of j for the target and the read
  always_comb begin
    j = 2'd1;
    w = 4'd0;
    w[j] += 1'b1;
    j = 2'd2;
  end
endmodule
