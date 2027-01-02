// Prints one row of values for each stimulus of `comb_bits_loop`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [2:0] be;
  logic [5:0] w;
  logic [5:0] y_vec;
  logic [7:0] y_arr;
  logic [7:0] y_item;
  logic [7:0] y_type;
  comb_bits_loop dut (.*);
  initial begin
    $display("be w | y_vec y_arr y_item y_type");
    for (int row = 0; row < 512; row++) begin
      {be, w} = 9'(row);
      #1;
      $display("%b %b | %b %b %b %b", be, w, y_vec, y_arr, y_item, y_type);
    end
    $finish;
  end
endmodule
