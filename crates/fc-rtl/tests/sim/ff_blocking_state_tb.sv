// Prints one row of values for each stimulus of `ff_blocking_state`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic clk = 0;
  logic rst_n;
  logic en;
  logic flip;
  logic [3:0] d;
  logic tgl;
  logic slow;
  logic [3:0] cnt;
  logic [3:0] seen;
  ff_blocking_state dut (.*);
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("rst_n en flip d | tgl slow cnt seen");
    for (int row = 0; row < 48; row++) begin
      logic [63:0] v;
      v = pick(row);
      rst_n = row > 0 && row % 17 != 0;
      en = row == 0 ? 1'b0 : 1'(v >> 13);
      flip = 1'(v >> 23);
      d = 4'(v >> 29);
      #1 clk = 1;
      #1 clk = 0;
      #1;
      $display("%b %b %b %b | %b %b %b %b",
               rst_n, en, flip, d, tgl, slow, cnt, seen);
      // The table holds the values after the first of two edges with one row.
      #1 clk = 1;
      #1 clk = 0;
    end
  end
endmodule
