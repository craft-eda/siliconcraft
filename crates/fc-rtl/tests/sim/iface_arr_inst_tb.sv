// Prints one row of values for each stimulus of `iface_arr_inst`: the inputs, then the outputs, in the
// order of the first row. The first half of the rows has no x, the second half has some.
module tb;
  logic [11:0] a;
  logic [2:0] en;
  logic [15:0] b;
  logic [11:0] y_same;
  logic [11:0] y_rev;
  logic [15:0] y_gen;
  iface_arr_inst dut (.*);
  function automatic logic [63:0] pick(input int seed, input bit with_x);
    logic [63:0] v, k;
    v = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    v = v ^ (v >> 29);
    k = 64'hbf58476d1ce4e5b9 * (64'(seed) + 64'd7);
    k = k & (k >> 7);
    for (int i = 0; i < 64; i++) pick[i] = with_x && k[i] ? 1'bx : v[i];
  endfunction
  initial begin
    $display("a en b | y_same y_rev y_gen");
    for (int row = 0; row < 24; row++) begin
      a = 12'(pick(3 * row + 0, row >= 12) >> 13);
      en = 3'(pick(3 * row + 1, row >= 12) >> 13);
      b = 16'(pick(3 * row + 2, row >= 12) >> 13);
      #1;
      $display("%b %b %b | %b %b %b", a, en, b, y_same, y_rev, y_gen);
    end
  end
endmodule
