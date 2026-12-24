// Prints one row of values for each stimulus of `expr_wild`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [7:0] a;
  logic b;
  logic [3:0] s;
  logic y_cat;
  logic y_ne;
  logic y_repl;
  logic y_ext;
  logic y_ext_sig;
  logic y_sig;
  logic y_sig_ne;
  logic y_and;
  expr_wild dut (.*);
  function automatic logic [63:0] pick(input int seed);
    pick = 64'h9e3779b97f4a7c15 * (64'(seed) + 64'd1);
    pick = pick ^ (pick >> 29);
  endfunction
  initial begin
    $display("a b s | y_cat y_ne y_repl y_ext y_ext_sig y_sig y_sig_ne y_and");
    for (int row = 0; row < 128; row++) begin
      logic [63:0] v;
      v = pick(row);
      a = 8'(v >> 13);
      b = 1'(v >> 23);
      s = 4'(v >> 29);
      if (row % 4 == 1) a = (a & 8'b11000010) | 8'b00010100;
      if (row % 4 == 2) a = (a & 8'b10001000) | 8'b01100110;
      if (row % 4 == 3) a = {s[3:2], a[5], 1'b1, s[1], a[2:1], 1'b0};
      if (row % 8 == 0) a = (a & 8'b00100101) | 8'b00001010;
      if (row % 8 == 4) a = (a & 8'b01110001) | 8'b10000110;
      if (row % 16 == 9) a = {3'b000, s[1:0], a[2], 1'b1, a[0]};
      if (row >= 64) for (int k = 0; k < 8; k++) if (v[40 + k] & v[50 + k]) a[k] = 1'bx;
      #1;
      $display("%b %b %b | %b %b %b %b %b %b %b %b",
               a, b, s, y_cat, y_ne, y_repl, y_ext, y_ext_sig, y_sig, y_sig_ne, y_and);
    end
  end
endmodule
