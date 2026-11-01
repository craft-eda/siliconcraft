// A register without a reset that the output reads in every step, also before its first write.
// Each side starts it at its own arbitrary value, so step 0 can differ.
module run_unreset_read (
    input  logic       clk_i,
    input  logic       rst_ni,
    input  logic [3:0] d_i,
    output logic [3:0] q_o
);
  always_ff @(posedge clk_i) begin
    q_o <= d_i;
  end
endmodule
