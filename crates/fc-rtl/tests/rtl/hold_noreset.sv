// A register without a reset that only holds its value: it starts at an arbitrary value.
module hold_noreset (
    input  logic clk_i,
    input  logic rst_ni,
    input  logic a_i,
    output logic y_o
);
  logic q;
  always_ff @(posedge clk_i) begin
    q <= q;
  end
  assign y_o = q & a_i;
endmodule
