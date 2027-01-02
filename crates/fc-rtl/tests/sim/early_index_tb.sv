// Prints one row of values for each stimulus of `early_index`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [4:0] x;
  logic [4:0] y;
  logic [4:0] z;
  logic [3:0] p;
  early_index dut (.*);
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("x y | z p");
    for (int row = 0; row < 64; row++) begin
      logic [63:0] v;
      v = pick(row);
      x = 5'(v >> 13);
      y = 5'(v >> 29);
      #1;
      $display("%b %b | %b %b",
               x, y, z, p);
    end
  end
endmodule
