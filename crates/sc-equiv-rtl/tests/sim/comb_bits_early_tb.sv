// Prints one row of values for each stimulus of `comb_bits_early`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [3:0] a;
  logic en;
  logic [3:0] y;
  logic [3:0] z;
  comb_bits_early dut (.*);
  initial begin
    $display("a en | y z");
    for (int row = 0; row < 32; row++) begin
      {a, en} = 5'(row);
      #1;
      $display("%b %b | %b %b", a, en, y, z);
    end
    $finish;
  end
endmodule
