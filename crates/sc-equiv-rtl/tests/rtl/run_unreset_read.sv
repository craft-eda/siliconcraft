// A register without a reset that the output reads in every step, also before its first load.
// Each side starts it at its own arbitrary value, so a step after the reset phase before the
// first load can differ.
module run_unreset_read (
    input  logic       clk_i,
    input  logic       rst_ni,
    input  logic       ld_i,
    input  logic [3:0] d_i,
    output logic [3:0] q_o
);
  always_ff @(posedge clk_i) begin
    if (ld_i) begin
      q_o <= d_i;
    end
  end
endmodule
