// Prints one row of values for each stimulus of `loop_rt_while`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [2:0] h;
  logic [7:0] a;
  logic [7:0] y_do;
  logic [7:0] y_while;
  loop_rt_while dut (.*);
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("h a | y_do y_while");
    for (int row = 0; row < 64; row++) begin
      logic [63:0] v;
      v = pick(row);
      h = 3'(row);
      a = 8'(v >> 13);
      #1;
      $display("%b %b | %b %b",
               h, a, y_do, y_while);
    end
  end
endmodule
