// Prints one row of values for each stimulus of `comb_case_wide_selector`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [2:0] s;
  logic [1:0] t;
  logic [7:0] d;
  logic [3:0] y;
  logic [3:0] z;
  logic [3:0] w;
  comb_case_wide_selector dut (.*);
  initial begin
    $display("s t d | y z w");
    for (int row = 0; row < 128; row++) begin
      logic [63:0] v;
      v = 64'h9e3779b97f4a7c15 * (64'(row) + 64'd1);
      v = v ^ (v >> 29);
      {s, t, d} = 13'({v[6+16:17], 6'(row)});
      #1;
      $display("%b %b %b | %b %b %b", s, t, d, y, z, w);
    end
    $finish;
  end
endmodule
