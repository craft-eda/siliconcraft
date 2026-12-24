// Prints one row of values for each stimulus of `pattern_default`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [3:0] a;
  logic [2:0] b;
  logic c;
  logic [12:0] y_enum;
  logic [12:0] y_ones;
  logic [12:0] y_cut;
  logic [9:0] y_un;
  logic [9:0] y_un_def;
  logic [9:0] y_pos;
  logic [9:0] y_zero;
  logic [9:0] y_proc;
  logic [7:0] y_arr;
  pattern_default dut (.*);
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("a b c | y_enum y_ones y_cut y_un y_un_def y_pos y_zero y_proc y_arr");
    for (int row = 0; row < 24; row++) begin
      logic [63:0] v;
      v = pick(row);
      a = 4'(v >> 13);
      b = 3'(v >> 23);
      c = 1'(row);
      #1;
      $display("%b %b %b | %b %b %b %b %b %b %b %b %b",
               a, b, c, y_enum, y_ones, y_cut, y_un, y_un_def, y_pos, y_zero, y_proc, y_arr);
    end
  end
endmodule
