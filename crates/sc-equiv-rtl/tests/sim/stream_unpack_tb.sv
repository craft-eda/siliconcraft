// Prints one row of values for each stimulus of `stream_unpack`: the inputs, then the outputs, in the
// order of the first row. The first half of the rows has no x, the second half has some.
module tb;
  logic [7:0] a;
  logic [11:0] w;
  logic [7:0] y_r1;
  logic [7:0] y_r2;
  logic [7:0] y_l1;
  logic [7:0] y_l3;
  logic [4:0] y_hi;
  logic [2:0] y_lo;
  logic [4:0] y_rhi;
  logic [2:0] y_rlo;
  logic [7:0] y_more;
  logic [7:0] y_trip;
  logic [7:0] y_both;
  logic [7:0] y_part;
  logic [4:0] y_nhi;
  logic [6:0] y_nlo;
  logic [7:0] y_two_state;
  stream_unpack dut (.*);
  function automatic logic [63:0] pick(input int seed, input bit with_x);
    logic [63:0] v, k;
    v = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    v = v ^ (v >> 29);
    k = 64'hbf58476d1ce4e5b9 * (64'(seed) + 64'd7);
    k = k & (k >> 7);
    for (int i = 0; i < 64; i++) pick[i] = with_x && k[i] ? 1'bx : v[i];
  endfunction
  initial begin
    $display("a w | y_r1 y_r2 y_l1 y_l3 y_hi y_lo y_rhi y_rlo y_more y_trip y_both y_part y_nhi y_nlo y_two_state");
    for (int row = 0; row < 24; row++) begin
      a = 8'(pick(2 * row + 0, row >= 12) >> 13);
      w = 12'(pick(2 * row + 1, row >= 12) >> 13);
      #1;
      $display("%b %b | %b %b %b %b %b %b %b %b %b %b %b %b %b %b %b", a, w, y_r1, y_r2, y_l1, y_l3, y_hi, y_lo, y_rhi, y_rlo, y_more, y_trip, y_both, y_part, y_nhi, y_nlo, y_two_state);
    end
  end
endmodule
