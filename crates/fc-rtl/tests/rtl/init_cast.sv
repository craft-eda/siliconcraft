// A system task that is not in the ignored set is refused.
module init_cast (input logic [3:0] a, output logic [3:0] y);
  always_comb $cast(y, a);
endmodule
