// The clock inverter `caliptra_prim_generic_clock_inv` of Caliptra.
// Built on sky130 cells instead of the generic model: the same module, parameters and ports,
// with the function of the generic model.
// `bench/corpus/rtl-bench-overlay.toml` (`[[replace]]`) reads this file in place of the upstream
// source for the kit sky130 and checks the hash of the upstream source it stands for.
//
// caliptra_prim_generic_clock_inv  clkinv_1  clk_no = ~clk_i, and with `HasScanMode` the multiplexer `clock_mux2` of the module name macro of
// `scanmode_i` between the inverted clock and the clock (the bypass for testing), as in the generic
// model: the instance `i_dft_tck_mux` and its parameter are kept. `NoFpgaBufG` has no function
// in the generic model either.
//
// The cell is declared at the end of this file as a module without a body: the flow binds it to
// the library cell of the same name as a black box (`cells` of the `[[replace]]` row), and the
// ports are the pins of the cell (without the supply pins).

`include "caliptra_prim_module_name_macros.svh"

module caliptra_prim_generic_clock_inv #(
  parameter bit HasScanMode = 1'b1,
  parameter bit NoFpgaBufG  = 1'b0 // only used in FPGA case
) (
  input        clk_i,
  input        scanmode_i,
  output logic clk_no      // Inverted
);

  if (HasScanMode) begin : gen_scan
    logic clk_ni;

    sky130_fd_sc_hd__clkinv_1 i_cell (.A(clk_i), .Y(clk_ni));

    `CALIPTRA_PRIM_MODULE_NAME(clock_mux2) #(
      .NoFpgaBufG(NoFpgaBufG)
    ) i_dft_tck_mux (
      .clk0_i ( clk_ni     ),
      .clk1_i ( clk_i      ), // bypass the inverted clock for testing
      .sel_i  ( scanmode_i ),
      .clk_o  ( clk_no     )
    );
  end else begin : gen_noscan
    logic unused_scanmode;
    assign unused_scanmode = scanmode_i;

    sky130_fd_sc_hd__clkinv_1 i_cell (.A(clk_i), .Y(clk_no));
  end

endmodule : caliptra_prim_generic_clock_inv

// The library cells.

module sky130_fd_sc_hd__clkinv_1 (A, Y);
input A ;
output Y ;
endmodule
