// A register that a kill input sets to x: the x latch of each bit is fed by an x constant, so it
// is not 0 in every reachable state. While the register holds x the output is a don't care.
module run_x_load (
    input  logic       clk_i,
    input  logic       rst_ni,
    input  logic       ld_i,
    input  logic       kill_i,
    input  logic [3:0] d_i,
    output logic [3:0] q_o
);
  always_ff @(posedge clk_i or negedge rst_ni) begin
    if (!rst_ni) begin
      q_o <= 4'h0;
    end else if (kill_i) begin
      q_o <= 4'bxxxx;
    end else if (ld_i) begin
      q_o <= d_i;
    end
  end
endmodule
