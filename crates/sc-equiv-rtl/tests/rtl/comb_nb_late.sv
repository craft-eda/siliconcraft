// A read in front of the blocking assignment, in a block with nonblocking ones.
module comb_nb_late (input logic [3:0] a, output logic [3:0] y);
  logic [3:0] t;
  always_comb begin
    y <= t;
    t = a;
  end
endmodule
