// Prints one row of values for each stimulus of `comb_nb_task`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [3:0] a;
  logic [3:0] b;
  logic [3:0] y;
  logic [3:0] z;
  comb_nb_task dut (.*);
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("a b | y z");
    for (int row = 0; row < 32; row++) begin
      logic [63:0] v;
      v = pick(row);
      a = 4'(v >> 13);
      b = 4'(v >> 23);
      #1;
      $display("%b %b | %b %b",
               a, b, y, z);
    end
  end
endmodule
