module comb_early (input logic [3:0] a, output logic [3:0] y, z);
  always_comb begin
    y = z;
    z = a;
  end
endmodule
