// Prints one row of values for each stimulus of `type_pkg_param`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [2:0] a;
  logic [4:0] b;
  logic [3:0] r;
  logic [5:0] s;
  logic [5:0] y_pair;
  logic [7:0] y_ext;
  logic [5:0] y_arr;
  logic [3:0] y_req;
  logic [6:0] y_sgn;
  logic [4:0] y_leaf;
  type_pkg_param dut (.*);
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("a b r s | y_pair y_ext y_arr y_req y_sgn y_leaf");
    for (int row = 0; row < 24; row++) begin
      logic [63:0] v;
      v = pick(row);
      a = 3'(v >> 13);
      b = 5'(v >> 23);
      r = 4'(v >> 29);
      s = 6'(v >> 37);
      #1;
      $display("%b %b %b %b | %b %b %b %b %b %b",
               a, b, r, s, y_pair, y_ext, y_arr, y_req, y_sgn, y_leaf);
    end
  end
endmodule
