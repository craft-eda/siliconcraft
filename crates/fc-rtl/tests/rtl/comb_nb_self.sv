// A nonblocking assignment takes effect after the block, so the second one reads the value of `t`
// from the evaluation before.
module comb_nb_self (input logic [3:0] a, output logic [3:0] y);
  logic [3:0] t;
  always_comb begin
    t <= a;
    y <= t;
  end
endmodule
