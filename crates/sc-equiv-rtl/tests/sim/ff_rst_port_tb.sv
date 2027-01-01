// Prints one row of values for each stimulus of `ff_rst_port`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic clk = 0;
  logic rst_n;
  logic [7:0] d;
  logic [7:0] q0, q1;
  logic [5:0] p0, p1;
  logic [2:0] s0, s1;
  ff_rst_port dut (.*);
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("rst_n d | q0 q1 p0 p1 s0 s1");
    for (int row = 0; row < 24; row++) begin
      logic [63:0] v;
      v = pick(row);
      rst_n = row % 5 != 0;
      d = 8'(v >> 13);
      #1 clk = 1;
      #1 clk = 0;
      #1;
      $display("%b %b | %b %b %b %b %b %b",
               rst_n, d, q0, q1, p0, p1, s0, s1);
      // The table holds the values after the first of two edges with one row.
      #1 clk = 1;
      #1 clk = 0;
    end
  end
endmodule
