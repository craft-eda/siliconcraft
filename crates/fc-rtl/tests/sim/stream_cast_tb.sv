// Prints one row of values for each stimulus of `stream_cast`: the inputs, then the outputs, in the
// order of the first row. The first half of the rows has no x, the second half has some.
module tb;
  logic [7:0] a;
  logic [7:0] b;
  logic [7:0] y_not;
  logic [15:0] y_sext;
  logic [15:0] y_zext;
  logic y_lt;
  logic y_ltu;
  logic [7:0] y_xor;
  logic [15:0] y_cat;
  stream_cast dut (.*);
  function automatic logic [63:0] pick(input int seed, input bit with_x);
    logic [63:0] v, k;
    v = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    v = v ^ (v >> 29);
    k = 64'hbf58476d1ce4e5b9 * (64'(seed) + 64'd7);
    k = k & (k >> 7);
    for (int i = 0; i < 64; i++) pick[i] = with_x && k[i] ? 1'bx : v[i];
  endfunction
  initial begin
    $display("a b | y_not y_sext y_zext y_lt y_ltu y_xor y_cat");
    for (int row = 0; row < 24; row++) begin
      a = 8'(pick(2 * row + 0, row >= 12) >> 13);
      b = 8'(pick(2 * row + 1, row >= 12) >> 13);
      #1;
      $display("%b %b | %b %b %b %b %b %b %b", a, b, y_not, y_sext, y_zext, y_lt, y_ltu, y_xor, y_cat);
    end
  end
endmodule
