// Prints one row of values for each stimulus of `iface_arr_sel`: the inputs, then the outputs, in the
// order of the first row. The first half of the rows has no x, the second half has some.
module tb;
  logic [3:0] a;
  logic [3:0] b;
  logic [4:0] y_up2;
  logic [4:0] y_up3;
  logic [4:0] y_up4;
  logic [4:0] y_dn5;
  logic [4:0] y_dn6;
  logic [4:0] y_dn7;
  logic [3:0] y_name;
  logic [11:0] y_gen;
  iface_arr_sel dut (.*);
  function automatic logic [63:0] pick(input int seed, input bit with_x);
    logic [63:0] v, k;
    v = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    v = v ^ (v >> 29);
    k = 64'hbf58476d1ce4e5b9 * (64'(seed) + 64'd7);
    k = k & (k >> 7);
    for (int i = 0; i < 64; i++) pick[i] = with_x && k[i] ? 1'bx : v[i];
  endfunction
  initial begin
    $display("a b | y_up2 y_up3 y_up4 y_dn5 y_dn6 y_dn7 y_name y_gen");
    for (int row = 0; row < 24; row++) begin
      a = 4'(pick(2 * row + 0, row >= 12) >> 13);
      b = 4'(pick(2 * row + 1, row >= 12) >> 13);
      #1;
      $display("%b %b | %b %b %b %b %b %b %b %b", a, b, y_up2, y_up3, y_up4, y_dn5, y_dn6, y_dn7, y_name, y_gen);
    end
  end
endmodule
