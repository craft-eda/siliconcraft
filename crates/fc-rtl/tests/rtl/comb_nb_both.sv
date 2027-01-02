// One variable with both kinds of assignment.
module comb_nb_both (input logic [3:0] a, input logic c, output logic [3:0] y);
  always_comb begin
    y = a;
    if (c) y <= ~a;
  end
endmodule
