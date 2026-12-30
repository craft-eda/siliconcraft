// The clock gate `cv32e40p_clock_gate` of CV32E40P.
// Built on sky130 cells instead of the generic model: the same module, parameters and ports,
// with the function of the generic model.
// `bench/corpus/rtl-bench-overlay.toml` (`[[replace]]`) reads this file in place of the upstream
// source for the kit sky130 and checks the hash of the upstream source it stands for.
//
// cv32e40p_clock_gate  sdlclkp_1  clk_o = clk_i & latch(en_i | scan_cg_en_i), the latch open while
// clk_i is low. The scan enable is active high, as in the behavioural model.
//
// The cell is declared at the end of this file as a module without a body: the flow binds it to
// the library cell of the same name as a black box (`cells` of the `[[replace]]` row), and the
// ports are the pins of the cell (without the supply pins).

module cv32e40p_clock_gate (
    input  logic clk_i,
    input  logic en_i,
    input  logic scan_cg_en_i,
    output logic clk_o
);

  sky130_fd_sc_hd__sdlclkp_1 i_cell (.CLK(clk_i), .GATE(en_i), .SCE(scan_cg_en_i), .GCLK(clk_o));

endmodule  // cv32e40p_clock_gate

// The library cells.

module sky130_fd_sc_hd__sdlclkp_1 (CLK, GATE, SCE, GCLK);
input CLK ;
input GATE ;
input SCE ;
output GCLK ;
endmodule
