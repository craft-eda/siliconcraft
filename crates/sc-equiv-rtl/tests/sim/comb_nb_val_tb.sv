// Prints one row of values for each stimulus of `comb_nb_val`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [3:0] a;
  logic [1:0] s;
  logic [3:0] y;
  logic [3:0] z;
  logic [3:0] w;
  logic [3:0] part;
  comb_nb_val dut (.*);
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("a s | y z w part");
    for (int row = 0; row < 32; row++) begin
      logic [63:0] v;
      v = pick(row);
      a = 4'(v >> 13);
      s = 2'(row);
      #1;
      $display("%b %b | %b %b %b %b",
               a, s, y, z, w, part);
    end
  end
endmodule
