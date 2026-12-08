// An 8-bit counter with a synchronous enable and an active-low asynchronous reset.
// SPDX-License-Identifier: Apache-2.0
module counter (
  input  logic       clk,
  input  logic       rst_n,
  input  logic       en,
  output logic [7:0] count
);
  always_ff @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      count <= '0;
    end else if (en) begin
      count <= count + 8'd1;
    end
  end
endmodule
