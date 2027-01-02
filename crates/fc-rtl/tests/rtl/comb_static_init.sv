// A static block local with an initial value: initialised once at time 0, not at each entry
// (6.21); it stays refused.
module comb_static_init (input logic [3:0] a, output logic [3:0] y);
  always_comb begin
    static logic [3:0] t = 4'd3;
    y = a + t;
  end
endmodule
