// Prints one row of values for each stimulus of `iface_array_input`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [11:0] d;
  logic [7:0] e;
  logic en;
  logic [1:0] k;
  logic [3:0] y;
  logic [3:0] s;
  logic [3:0] z;
  iface_array_input dut (.*);
  initial begin
    $display("d e en k | y s z");
    for (int row = 0; row < 128; row++) begin
      logic [63:0] v;
      v = 64'h9e3779b97f4a7c15 * (64'(row) + 64'd1);
      v = v ^ (v >> 29);
      {d, e, en, k} = 23'({v[16+16:17], 6'(row)});
      #1;
      $display("%b %b %b %b | %b %b %b", d, e, en, k, y, s, z);
    end
    $finish;
  end
endmodule
