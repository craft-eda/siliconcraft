// Prints one row of values for each stimulus of `ff_async_cmp`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic clk = 0;
  logic rst_n;
  logic rst;
  logic [3:0] d;
  logic [3:0] a_o;
  logic [3:0] b_o;
  logic [3:0] c_o;
  logic [3:0] e_o;
  logic [3:0] f_o;
  ff_async_cmp dut (.*);
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("rst_n rst d | a_o b_o c_o e_o f_o");
    for (int row = 0; row < 24; row++) begin
      logic [63:0] v;
      v = pick(row);
      rst_n = row % 5 != 0;
      rst = row % 7 == 0;
      d = 4'(v >> 13);
      #1 clk = 1;
      #1 clk = 0;
      #1;
      $display("%b %b %b | %b %b %b %b %b",
               rst_n, rst, d, a_o, b_o, c_o, e_o, f_o);
      // The table holds the values after the first of two edges with one row.
      #1 clk = 1;
      #1 clk = 0;
    end
  end
endmodule
