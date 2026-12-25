// Prints one row of values for each stimulus of `expr_clog2_const`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [7:0] a;
  wire [7:0] y0;
  wire [7:0] y1;
  wire [7:0] y2;
  wire [7:0] y3;
  wire [7:0] y4;
  wire [7:0] y5;
  expr_clog2_const dut (.a(a), .y0(y0), .y1(y1), .y2(y2), .y3(y3), .y4(y4), .y5(y5));
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("a | y0 y1 y2 y3 y4 y5");
    for (int row = 0; row < 128; row++) begin
      a = 8'(pick(2 * row + 0) >> 13);
      #1;
      $display("%b | %b %b %b %b %b %b",
               a, y0, y1, y2, y3, y4, y5);
    end
    $finish;
  end
endmodule
