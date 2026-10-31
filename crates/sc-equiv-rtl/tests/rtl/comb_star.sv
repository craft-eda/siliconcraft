// always @* is combinational; a compound assignment; a block-local variable.
module comb_star (input logic [3:0] a, b, output logic [3:0] y, z);
  always @* begin
    logic [3:0] t;
    t = a;
    y = a;
    y += b;
    z = t;
  end
endmodule
