// A register with a synchronous reset to 0 that holds or ORs in a hold-only register `p`
// (asynchronous reset): its cone reaches only reset registers.
module hold_sync (
    input  logic clk_i,
    input  logic rst_ni,
    input  logic a_i,
    output logic y_o
);
  logic p, q;
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) p <= 1'b0;
    else p <= p;
  end
  always_ff @(posedge clk_i) begin
    if (!rst_ni) q <= 1'b0;
    else q <= q | p;
  end
  assign y_o = q & a_i;
endmodule
