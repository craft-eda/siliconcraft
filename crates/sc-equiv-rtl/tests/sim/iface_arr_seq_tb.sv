// Prints one row of values for each stimulus of `iface_arr_seq`: the inputs, then the outputs, in the
// order of the first row. The first half of the rows has no x, the second half has some.
module tb;
  logic clk = 0;
  logic [7:0] a;
  logic en;
  logic [1:0] sel;
  logic r;
  logic [3:0] y_d;
  logic y_v;
  logic [2:0] y_r;
  logic [3:0] y_name;
  iface_arr_seq dut (.*);
  function automatic logic [63:0] pick(input int seed, input bit with_x);
    logic [63:0] v, k;
    v = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    v = v ^ (v >> 29);
    k = 64'hbf58476d1ce4e5b9 * (64'(seed) + 64'd7);
    k = k & (k >> 7);
    for (int i = 0; i < 64; i++) pick[i] = with_x && k[i] ? 1'bx : v[i];
  endfunction
  initial begin
    $display("a en sel r | y_d y_v y_r y_name");
    for (int row = 0; row < 24; row++) begin
      a = 8'(pick(4 * row + 0, row >= 12) >> 13);
      en = 1'(pick(4 * row + 1, row >= 12) >> 13);
      sel = 2'(pick(4 * row + 2, row >= 12) >> 13);
      r = 1'(pick(4 * row + 3, row >= 12) >> 13);
      #1 clk = 1;
      #1 clk = 0;
      #1;
      $display("%b %b %b %b | %b %b %b %b", a, en, sel, r, y_d, y_v, y_r, y_name);
    end
  end
endmodule
