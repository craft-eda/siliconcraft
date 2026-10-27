// Behavioural stand-in for the clock gating cell of Ibex, used by the frontend corpus
// (`bench/frontend/ibex.toml`) in place of the library clock gate. The latch is
// transparent while the clock is low, and the gated clock is the latched enable and the
// clock. The ports and parameters are those of `prim_clock_gating` of the lowRISC primitive
// library.
module prim_clock_gating #(
  parameter bit NoFpgaGate = 1'b0,
  parameter bit FpgaBufGlobal = 1'b1
) (
  input        clk_i,
  input        en_i,
  input        test_en_i,
  output logic clk_o
);

  logic en_latch;
  always_latch begin
    if (!clk_i) begin
      en_latch = en_i | test_en_i;
    end
  end
  assign clk_o = en_latch & clk_i;

endmodule
