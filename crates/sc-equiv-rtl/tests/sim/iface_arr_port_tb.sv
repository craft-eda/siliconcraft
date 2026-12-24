// Prints one row of values for each stimulus of `iface_arr_port`: the inputs, then the outputs, in the
// order of the first row. The first half of the rows has no x, the second half has some.
module tb;
  logic [15:0] a;
  logic [15:0] b;
  logic [15:0] y_up_whole;
  logic [15:0] y_up_slice;
  logic [3:0] y_up_one;
  logic [15:0] y_up_own;
  logic [15:0] y_dn_whole;
  logic [15:0] y_dn_slice;
  logic [3:0] y_dn_one;
  logic [15:0] y_dn_own;
  logic [15:0] y_two;
  logic [15:0] y_idx;
  iface_arr_port dut (.*);
  function automatic logic [63:0] pick(input int seed, input bit with_x);
    logic [63:0] v, k;
    v = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    v = v ^ (v >> 29);
    k = 64'hbf58476d1ce4e5b9 * (64'(seed) + 64'd7);
    k = k & (k >> 7);
    for (int i = 0; i < 64; i++) pick[i] = with_x && k[i] ? 1'bx : v[i];
  endfunction
  initial begin
    $display("a b | y_up_whole y_up_slice y_up_one y_up_own y_dn_whole y_dn_slice y_dn_one y_dn_own y_two y_idx");
    for (int row = 0; row < 24; row++) begin
      a = 16'(pick(2 * row + 0, row >= 12) >> 13);
      b = 16'(pick(2 * row + 1, row >= 12) >> 13);
      #1;
      $display("%b %b | %b %b %b %b %b %b %b %b %b %b", a, b, y_up_whole, y_up_slice, y_up_one, y_up_own, y_dn_whole, y_dn_slice, y_dn_one, y_dn_own, y_two, y_idx);
    end
  end
endmodule
