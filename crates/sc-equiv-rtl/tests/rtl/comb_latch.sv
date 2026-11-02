module comb_latch (input logic c, input logic [3:0] a, output logic [3:0] y);
  always_comb begin
    if (c) y = a;
  end
endmodule
