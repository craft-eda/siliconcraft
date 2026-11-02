module comb_two_idx (output bit [3:0] y);
  logic [1:0] i;
  assign i = 2'bx0;
  always_comb begin
    y = 4'd0;
    y[i] = 1'b1;
  end
endmodule
