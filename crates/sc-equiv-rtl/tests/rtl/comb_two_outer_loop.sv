// An x condition around a loop whose two-state control variable is declared outside the branch.
module comb_two_outer_loop (input logic [3:0] a, output logic [3:0] y);
  logic c;
  assign c = 1'bx;
  always_comb begin
    int unsigned i;
    y = '0;
    if (c) begin
      for (i = 0; i < 4; i++) y[i] = a[i];
    end
  end
endmodule
