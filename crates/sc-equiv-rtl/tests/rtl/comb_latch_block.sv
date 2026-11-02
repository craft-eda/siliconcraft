module comb_latch_block (input logic c, input logic [3:0] a, output logic [3:0] y);
  always_latch begin
    if (c) y = a;
  end
endmodule
