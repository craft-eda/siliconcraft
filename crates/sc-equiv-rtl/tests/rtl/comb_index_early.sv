module comb_index_early (output logic [3:0] v);
  logic [1:0] i;
  always_comb begin
    v = 4'd0;
    v[i] = 1'b1;
    i = 2'd1;
  end
endmodule
