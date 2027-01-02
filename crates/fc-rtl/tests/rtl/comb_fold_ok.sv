module comb_fold_ok #(
  parameter bit EN = 1'b1,
  parameter bit OFF = 1'b0
) (input logic c, input logic [3:0] a, input logic [3:0] q, output logic [3:0] y);
  localparam bit BOTH = EN && !OFF;
  always_comb begin
    if (BOTH) y = q;
    if (OFF) y = 4'd0;
    if (c) y = a;
  end
endmodule
