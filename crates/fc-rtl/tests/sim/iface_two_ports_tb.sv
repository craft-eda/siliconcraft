// Prints one row of values for each stimulus of `iface_two_ports`: the inputs, then the outputs, in the
// order of the first row. The first half of the rows has no x, the second half has some.
module tb;
  logic [3:0] a;
  logic [3:0] b;
  logic [4:0] y_swap;
  logic [4:0] y_order;
  logic [4:0] y_same;
  logic [4:0] y_fwd;
  logic [3:0] y_cp;
  logic [3:0] y_name;
  iface_two_ports dut (.*);
  function automatic logic [63:0] pick(input int seed, input bit with_x);
    logic [63:0] v, k;
    v = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    v = v ^ (v >> 29);
    k = 64'hbf58476d1ce4e5b9 * (64'(seed) + 64'd7);
    k = k & (k >> 7);
    for (int i = 0; i < 64; i++) pick[i] = with_x && k[i] ? 1'bx : v[i];
  endfunction
  initial begin
    $display("a b | y_swap y_order y_same y_fwd y_cp y_name");
    for (int row = 0; row < 24; row++) begin
      a = 4'(pick(2 * row + 0, row >= 12) >> 13);
      b = 4'(pick(2 * row + 1, row >= 12) >> 13);
      #1;
      $display("%b %b | %b %b %b %b %b %b", a, b, y_swap, y_order, y_same, y_fwd, y_cp, y_name);
    end
  end
endmodule
