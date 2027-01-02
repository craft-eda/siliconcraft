// Prints one row of values for each stimulus of `comb_kept_bits`: the inputs, then the outputs, in the
// order of the first row.
module tb;
  logic [2:0] in;
  logic sel;
  logic [2:0] resp;
  logic [2:0] kind;
  logic pop;
  comb_kept_bits dut (.*);
  initial begin
    $display("in sel | resp kind pop");
    for (int row = 0; row < 16; row++) begin
      {in, sel} = 4'(row);
      #1;
      $display("%b %b | %b %b %b", in, sel, resp, kind, pop);
    end
    $finish;
  end
endmodule
