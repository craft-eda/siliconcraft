// The load enable is the constant 0: the register keeps its reset value 0.
module hold_en0 (
    input  logic clk_i,
    input  logic rst_ni,
    input  logic a_i,
    input  logic d_i,
    output logic y_o
);
  localparam logic EN = 1'b0;
  logic q;
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) q <= 1'b0;
    else if (EN) q <= d_i;
  end
  assign y_o = q | a_i;
endmodule
