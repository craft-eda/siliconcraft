// Prints one row of values for each stimulus of `comb_dyn_part`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [2:0] p;
  logic [1:0] l;
  logic [2:0] o;
  logic [7:0] d;
  logic [95:0] init;
  wire [95:0] y;
  wire [47:0] up;
  wire [47:0] down;
  wire [31:0] cat;
  wire [19:0] both;
  comb_dyn_part dut (.p(p), .l(l), .o(o), .d(d), .init(init), .y(y), .up(up), .down(down), .cat(cat), .both(both));
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("p l o d init | y up down cat both");
    for (int row = 0; row < 192; row++) begin
      p = 3'(pick(6 * row + 0) >> 13);
      l = 2'(pick(6 * row + 1) >> 13);
      o = 3'(pick(6 * row + 2) >> 13);
      d = 8'(pick(6 * row + 3) >> 13);
      init = 96'({pick(97 * row + 4), pick(89 * row + 9)} >> 13);
      #1;
      $display("%b %b %b %b %b | %b %b %b %b %b",
               p, l, o, d, init, y, up, down, cat, both);
    end
    $finish;
  end
endmodule
