// Prints one row of values for each stimulus of `loop_rt_return`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [3:0] a;
  logic [1:0] n;
  logic c;
  logic [2:0] k_task;
  logic [2:0] k_brk;
  logic [2:0] k_two;
  logic [3:0] y_uniq;
  loop_rt_return dut (.*);
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("a n c | k_task k_brk k_two y_uniq");
    for (int row = 0; row < 64; row++) begin
      logic [63:0] v;
      v = pick(row);
      a = row < 32 ? 4'(row >> 1) : 4'(v >> 13) & 4'(v >> 23);
      n = 2'(v >> 29);
      c = 1'(row);
      #1;
      $display("%b %b %b | %b %b %b %b",
               a, n, c, k_task, k_brk, k_two, y_uniq);
    end
  end
endmodule
