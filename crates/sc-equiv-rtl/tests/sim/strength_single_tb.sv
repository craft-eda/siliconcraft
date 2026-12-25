// Prints one row of values for each stimulus of `strength_single`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [3:0] d;
  wire [3:0] a;
  wire [3:0] c;
  wire [3:0] e;
  strength_single dut (.d(d), .a(a), .c(c), .e(e));
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("d | a c e");
    for (int row = 0; row < 32; row++) begin
      d = 4'(pick(2 * row + 0) >> 13);
      #1;
      $display("%b | %b %b %b",
               d, a, c, e);
    end
    $finish;
  end
endmodule
