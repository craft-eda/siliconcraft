// Prints one row of values for each stimulus of `ff_clock_vector`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic clk = 0;
  logic rst_n;
  logic [3:0] en;
  logic [7:0] d;
  logic [3:0] q;
  logic [4:0] p;
  logic [1:0] back;
  ff_clock_vector dut (.*);
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("rst_n en d | q p back");
    for (int row = 0; row < 48; row++) begin
      logic [63:0] v;
      v = pick(row);
      rst_n = row % 16 != 0;
      en = 4'(v >> 9);
      d = 8'(v >> 21);
      #1 clk = 1;
      #1 clk = 0;
      #1;
      $display("%b %b %b | %b %b %b",
               rst_n, en, d, q, p, back);
      // The table holds the values after the first of two edges with one row.
      #1 clk = 1;
      #1 clk = 0;
    end
  end
endmodule
