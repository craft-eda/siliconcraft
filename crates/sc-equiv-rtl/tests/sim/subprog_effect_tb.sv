// Prints one row of values for each stimulus of `subprog_effect`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [1:0] s;
  logic [3:0] a;
  logic en;
  logic [3:0] d;
  logic load;
  logic ready;
  logic [3:0] n;
  logic [3:0] p;
  logic [3:0] e;
  subprog_effect dut (.*);
  initial begin
    $display("s a en | d load ready n p e");
    for (int row = 0; row < 128; row++) begin
      {s, a, en} = 7'(row);
      #1;
      $display("%b %b %b | %b %b %b %b %b %b", s, a, en, d, load, ready, n, p, e);
    end
    $finish;
  end
endmodule
