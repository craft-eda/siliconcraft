// An x condition around a two-state block local declared in the branch.
module comb_two_scope_local (input logic [3:0] a, output logic [3:0] y);
  logic c;
  assign c = 1'bx;
  always_comb begin
    y = '0;
    if (c) begin
      bit [3:0] t;
      t = a;
      y = t;
    end
  end
endmodule
