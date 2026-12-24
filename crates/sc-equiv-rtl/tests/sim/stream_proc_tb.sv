// Prints one row of values for each stimulus of `stream_proc`: the inputs, then the outputs, in the
// order of the first row. The first half of the rows has no x, the second half has some.
module tb;
  logic clk = 0;
  logic [7:0] a;
  logic [3:0] b;
  logic c;
  logic [7:0] y;
  logic [3:0] z;
  logic [7:0] y_fn;
  logic [15:0] y_loop;
  logic [7:0] y_idx;
  logic [7:0] q;
  logic [3:0] r;
  stream_proc dut (.*);
  function automatic logic [63:0] pick(input int seed, input bit with_x);
    logic [63:0] v, k;
    v = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    v = v ^ (v >> 29);
    k = 64'hbf58476d1ce4e5b9 * (64'(seed) + 64'd7);
    k = k & (k >> 7);
    for (int i = 0; i < 64; i++) pick[i] = with_x && k[i] ? 1'bx : v[i];
  endfunction
  initial begin
    $display("a b c | y z y_fn y_loop y_idx q r");
    for (int row = 0; row < 24; row++) begin
      a = 8'(pick(3 * row + 0, row >= 12) >> 13);
      b = 4'(pick(3 * row + 1, row >= 12) >> 13);
      c = 1'(pick(3 * row + 2, row >= 12) >> 13);
      #1 clk = 1;
      #1 clk = 0;
      #1;
      $display("%b %b %b | %b %b %b %b %b %b %b", a, b, c, y, z, y_fn, y_loop, y_idx, q, r);
    end
  end
endmodule
