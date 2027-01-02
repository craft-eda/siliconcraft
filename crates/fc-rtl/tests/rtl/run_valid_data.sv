// A data register without a reset under a valid bit with an asynchronous reset: the output reads
// the data only while the valid bit is set, and the valid bit is set only by a load that also
// writes the data. The arbitrary start of the data register is never seen.
module run_valid_data (
    input  logic       clk_i,
    input  logic       rst_ni,
    input  logic       ld_i,
    input  logic [3:0] d_i,
    output logic [3:0] q_o
);
  logic       valid_q;
  logic [3:0] data_q;
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) begin
      valid_q <= 1'b0;
    end else if (ld_i) begin
      valid_q <= 1'b1;
    end
  end
  always_ff @(posedge clk_i) begin
    if (ld_i) begin
      data_q <= d_i;
    end
  end
  assign q_o = valid_q ? data_q : 4'h0;
endmodule
