// The Ibex flip-flop: an active-low asynchronous reset and an enable.
module ff_async (
    input  logic       clk_i,
    input  logic       rst_ni,
    input  logic       en_i,
    input  logic [3:0] d_i,
    output logic [3:0] q_o
);
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) begin
      q_o <= 4'h5;
    end else if (en_i) begin
      q_o <= d_i;
    end
  end
endmodule
