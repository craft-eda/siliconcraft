// The next value is `q & b_i` and the reset value 0: the register stays 0.
module hold_and (
    input  logic clk_i,
    input  logic rst_ni,
    input  logic a_i,
    input  logic b_i,
    output logic y_o
);
  logic q;
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) q <= 1'b0;
    else q <= q & b_i;
  end
  assign y_o = q | a_i;
endmodule
