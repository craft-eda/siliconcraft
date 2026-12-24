// Prints one row of values for each stimulus of `loop_rt`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic clk = 0;
  logic [2:0] h;
  logic [7:0] a;
  logic [15:0] s;
  logic [15:0] y_le;
  logic [3:0] k_le;
  logic [2:0] y_lsd;
  logic [11:0] y_pack;
  logic [7:0] y_jump;
  logic [4:0] y_nest;
  logic [7:0] y_case;
  logic [7:0] q;
  loop_rt dut (.*);
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("h a s | y_le k_le y_lsd y_pack y_jump y_nest y_case q");
    for (int row = 0; row < 64; row++) begin
      logic [63:0] v;
      v = pick(row);
      h = 3'(row);
      a = 8'(v >> 13);
      s = 16'(v >> 23) & 16'(v >> 40);
      if (row / 8 % 3 == 1) begin
        a = a & 8'hf0;
        s = s & 16'h00ff;
      end
      if (row / 8 % 3 == 2) a = 8'hff << (row % 9);
      #1 clk = 1;
      #1 clk = 0;
      #1;
      $display("%b %b %b | %b %b %b %b %b %b %b %b",
               h, a, s, y_le, k_le, y_lsd, y_pack, y_jump, y_nest, y_case, q);
      // The table holds the values after the first of two edges with one row.
      #1 clk = 1;
      #1 clk = 0;
    end
  end
endmodule
