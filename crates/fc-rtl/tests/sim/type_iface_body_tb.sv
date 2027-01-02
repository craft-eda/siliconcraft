// Prints one row of values for each stimulus of `type_iface_body`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [19:0] a;
  logic [12:0] b;
  logic [1:0] r_a;
  logic r_b;
  logic [9:0] y0;
  logic [9:0] y1;
  logic [12:0] y2;
  logic [7:0] s0;
  logic [7:0] s1;
  logic [7:0] s2;
  logic [7:0] u0;
  logic [7:0] u1;
  logic [7:0] u2;
  logic [3:0] m0;
  logic [3:0] m1;
  logic [3:0] m2;
  type_iface_body dut (.*);
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("a b | r_a r_b y0 y1 y2 s0 s1 s2 u0 u1 u2 m0 m1 m2");
    for (int row = 0; row < 24; row++) begin
      logic [63:0] v;
      v = pick(row);
      a = 20'(v >> 13);
      b = 13'(v >> 40);
      #1;
      $display("%b %b | %b %b %b %b %b %b %b %b %b %b %b %b %b %b",
               a, b, r_a, r_b, y0, y1, y2, s0, s1, s2, u0, u1, u2, m0, m1, m2);
    end
  end
endmodule
