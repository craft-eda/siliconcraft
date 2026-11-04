// An x condition around a loop whose control variable is two-state and declared in the branch.
module comb_two_scope_for (input logic [3:0] a, output logic [3:0] y);
  logic c;
  assign c = 1'bx;
  always_comb begin
    y = '0;
    if (c) begin
      for (int unsigned i = 0; i < 4; i++) y[i] = a[i];
    end
  end
endmodule
