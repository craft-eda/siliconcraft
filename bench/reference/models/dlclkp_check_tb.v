// Exhaustive comparison of the hand-written clock gate model with the PDK functional model of
// the same cell (`cargo xtask bench sec --model-check`).
//
// Every instance pair starts at one of the four (CLK, GATE) values with the latch unknown and
// then applies MOVES moves. A move toggles CLK or toggles GATE (never both at once, because two
// simultaneous input events race in a zero delay simulation). All 2**MOVES move sequences of
// every start are applied, one instance pair each, and the two outputs are compared with `!==`
// after the start and after every move, so an x on one side only is a mismatch.
//
// `sc_model_dlclkp_1` is the model under test (its module renamed by the command, because the
// PDK file declares `sky130_fd_sc_hd__dlclkp_1` too); `sky130_fd_sc_hd__dlclkp_1` is the PDK model.
// The last line printed is the summary that the command reads.
`timescale 1ns / 1ps

module dlclkp_pair #(
    parameter integer START = 0,
    parameter integer SEQ = 0,
    parameter integer MOVES = 12
) ();
  reg clk;
  reg gate;
  wire g_model;
  wire g_pdk;
  sc_model_dlclkp_1 model (
      .CLK(clk),
      .GATE(gate),
      .GCLK(g_model)
  );
  sky130_fd_sc_hd__dlclkp_1 pdk (
      .CLK(clk),
      .GATE(gate),
      .GCLK(g_pdk)
  );
  integer i;
  task compare;
    begin
      dlclkp_check_tb.compared = dlclkp_check_tb.compared + 1;
      if (g_pdk === 1'bx) dlclkp_check_tb.unknown = dlclkp_check_tb.unknown + 1;
      if (g_pdk === 1'b1) dlclkp_check_tb.pulses = dlclkp_check_tb.pulses + 1;
      if (g_model !== g_pdk) begin
        dlclkp_check_tb.mismatches = dlclkp_check_tb.mismatches + 1;
        if (dlclkp_check_tb.mismatches <= 5)
          $display("mismatch start=%0d seq=%0d step=%0d model=%b pdk=%b", START, SEQ, i, g_model,
                   g_pdk);
      end
    end
  endtask
  initial begin
    clk  = START[0];
    gate = START[1];
    i = 0;
    #1 compare;
    for (i = 1; i <= MOVES; i = i + 1) begin
      if (SEQ[i-1]) clk = ~clk;
      else gate = ~gate;
      #1 compare;
    end
  end
endmodule

module dlclkp_check_tb;
  parameter integer MOVES = 12;
  integer compared;
  integer unknown;
  integer pulses;
  integer mismatches;
  initial begin
    compared = 0;
    unknown = 0;
    pulses = 0;
    mismatches = 0;
  end
  genvar s;
  generate
    for (s = 0; s < 4 * (1 << MOVES); s = s + 1) begin : pairs
      dlclkp_pair #(
          .START(s >> MOVES),
          .SEQ(s & ((1 << MOVES) - 1)),
          .MOVES(MOVES)
      ) pair ();
    end
  endgenerate
  initial begin
    #(MOVES + 3);
    $display("dlclkp-check pairs=%0d moves=%0d compared=%0d unknown=%0d high=%0d mismatches=%0d",
             4 * (1 << MOVES), MOVES, compared, unknown, pulses, mismatches);
    $finish;
  end
endmodule
