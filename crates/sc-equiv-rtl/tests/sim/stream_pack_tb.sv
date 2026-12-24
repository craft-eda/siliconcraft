// Prints one row of values for each stimulus of `stream_pack`: the inputs, then the outputs, in the
// order of the first row. The first half of the rows has no x, the second half has some.
module tb;
  logic [7:0] a;
  logic [2:0] b;
  logic [3:0] s;
  logic [7:0] y_r1;
  logic [7:0] y_r2;
  logic [7:0] y_r3;
  logic [7:0] y_r4;
  logic [7:0] y_r8;
  logic [7:0] y_r9;
  logic [7:0] y_l1;
  logic [7:0] y_l3;
  logic [10:0] y_two;
  logic [10:0] y_two_l;
  logic [15:0] y_wide;
  logic [15:0] y_wide_l;
  logic [15:0] y_wide_s;
  logic [10:0] y_nest;
  logic [10:0] y_nest_l;
  logic [7:0] y_nest_same;
  logic [15:0] y_bytes;
  logic [15:0] y_type;
  logic [7:0] y_asc;
  logic [7:0] y_sel;
  logic [15:0] y_cat;
  logic [15:0] y_const;
  logic [7:0] y_two_state;
  logic [7:0] y_tern;
  stream_pack dut (.*);
  function automatic logic [63:0] pick(input int seed, input bit with_x);
    logic [63:0] v, k;
    v = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    v = v ^ (v >> 29);
    k = 64'hbf58476d1ce4e5b9 * (64'(seed) + 64'd7);
    k = k & (k >> 7);
    for (int i = 0; i < 64; i++) pick[i] = with_x && k[i] ? 1'bx : v[i];
  endfunction
  initial begin
    $display("a b s | y_r1 y_r2 y_r3 y_r4 y_r8 y_r9 y_l1 y_l3 y_two y_two_l y_wide y_wide_l y_wide_s y_nest y_nest_l y_nest_same y_bytes y_type y_asc y_sel y_cat y_const y_two_state y_tern");
    for (int row = 0; row < 24; row++) begin
      a = 8'(pick(3 * row + 0, row >= 12) >> 13);
      b = 3'(pick(3 * row + 1, row >= 12) >> 13);
      s = 4'(pick(3 * row + 2, row >= 12) >> 13);
      #1;
      $display("%b %b %b | %b %b %b %b %b %b %b %b %b %b %b %b %b %b %b %b %b %b %b %b %b %b %b %b", a, b, s, y_r1, y_r2, y_r3, y_r4, y_r8, y_r9, y_l1, y_l3, y_two, y_two_l, y_wide, y_wide_l, y_wide_s, y_nest, y_nest_l, y_nest_same, y_bytes, y_type, y_asc, y_sel, y_cat, y_const, y_two_state, y_tern);
    end
  end
endmodule
