module comb_fold_latch #(
  parameter bit EN = 1'b0
) (input logic c, input logic [3:0] a, input logic [3:0] q, output logic [3:0] y);
  always_comb begin
    if (EN) y = q;
    if (c) y = a;
  end
endmodule
