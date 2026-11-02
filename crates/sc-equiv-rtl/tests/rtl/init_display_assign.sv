// The argument of an ignored task assigns.
module init_display_assign (input logic [3:0] d, output logic [3:0] y);
  always_comb begin
    $display("%d", (y = d));
  end
endmodule
