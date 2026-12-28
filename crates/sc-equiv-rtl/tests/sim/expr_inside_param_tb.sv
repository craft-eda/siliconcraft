// Prints one row of values for each stimulus of `expr_inside_param`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [3:0] a;
  logic [2:0] y;
  logic [1:0] w;
  logic z;
  expr_inside_param dut (.*);
  initial begin
    $display("a | y w z");
    for (int row = 0; row < 16; row++) begin
      {a} = 4'(row);
      #1;
      $display("%b | %b %b %b", a, y, w, z);
    end
    $finish;
  end
endmodule
