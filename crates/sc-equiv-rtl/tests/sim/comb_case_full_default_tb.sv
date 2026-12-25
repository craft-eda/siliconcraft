// Prints one row of values for each stimulus of `comb_case_full_default`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic u;
  logic s;
  logic [1:0] t;
  logic [7:0] d;
  wire [3:0] y;
  wire [3:0] z;
  wire [3:0] w;
  comb_case_full_default dut (.u(u), .s(s), .t(t), .d(d), .y(y), .z(z), .w(w));
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("u s t d | y z w");
    for (int row = 0; row < 64; row++) begin
      u = 1'(pick(5 * row + 0) >> 13);
      s = 1'(pick(5 * row + 1) >> 13);
      t = 2'(pick(5 * row + 2) >> 13);
      d = 8'(pick(5 * row + 3) >> 13);
      #1;
      $display("%b %b %b %b | %b %b %b",
               u, s, t, d, y, z, w);
    end
    $finish;
  end
endmodule
