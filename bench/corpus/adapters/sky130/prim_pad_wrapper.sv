// The pad wrapper of OpenTitan on the sky130 I/O cells: the module `prim_pad_wrapper` of the
// generated abstract wrapper (`prim_pad_wrapper.sv`), with the same parameters and ports, built
// on the cells of `sky130_ef_io` instead of the generic model. `bench/corpus/rtl-bench-overlay.toml`
// (`[[replace]]`) reads this file in its place for the kit sky130 and checks the hash of the
// upstream source it stands for.
//
// Cells, by pad type:
//   InputStd, BidirStd, BidirTol, BidirOd, DualBidirTol: `sky130_ef_io__gpiov2_pad_wrapped`. The
//     library has one digital pad; the voltage tolerant, open drain and dual pad types use it
//     too (see below).
//   AnalogIn0, AnalogIn1: `sky130_ef_io__analog_pad`, the pad of the analog signal. The analog
//     consumer is wired to the pad net by the chip, as upstream; the pad has no data pin, so the
//     digital outputs are 0.
// Any other pad type is an elaboration error.
//
// The cells are declared at the end of this file as modules without a body: the flow binds each
// to the library cell of the same name as a black box (`cells` of the `[[replace]]` row), and the
// ports are the pins of the cell, so a bus pin (DM) and the pad pin (inout) connect as ports.
//
// Supplies are not ports of this module. The I/O ring connects them by abutment.
//
// Control of the digital pad (SkyWater sky130_fd_io user guide, Table 102, drive modes DM):
//   driving (the output enable of the pad, after the virtual open drain):
//     OE_N = 0, OUT = data, DM = 100 (open drain) for `od_en` = 1, else DM = 110 (strong
//     push-pull) for `drive_strength[0]` = 1, DM = 111 (the 5 kOhm drivers, the weak one) for
//     `drive_strength[0]` = 0.
//   not driving, `pull_en` = 1:
//     OE_N = 0, OUT = `pull_select`, DM = 111: the 5 kOhm driver of the pull direction. The pad
//     has no pull while its output is tri-stated, so a pull is a resistive drive.
//   not driving, `pull_en` = 0:
//     OE_N = 1, DM = 001 (input only).
//   INP_DIS = ~(ie_i & ~input_disable). The input buffer reads the pad in every mode but the
//   analog one.
//
// Inputs that this module has no signal for, tied as the sky130_fd_io user guide gives them for a
// pad in normal operation, with no analog function and no power sequencing:
//   ENABLE_H, ENABLE_VDDA_H, ENABLE_INP_H, HLD_H_N: 1, from the TIE_HI_ESD pin of the pad. These
//     inputs are in the I/O supply domain in the Liberty file (`input_voltage`
//     GENERAL_IO_VDDIO_VOLTAGE, related power pin VDDIO or VDDA), as the tie pins are, so the
//     tie is a connection inside one domain. The guide ties ENABLE_INP_H to the tie pins of the
//     I/O cell [Table 107]; the other three are tied the same way (our choice). The enables are
//     on and the pad is not held.
//   ENABLE_VDDIO: 1, a constant of the core domain: the Liberty file puts it in the core
//     domain (GENERAL_CORE_VOLTAGE, related power pin VCCHIB), so a tie pin of the I/O domain
//     would cross domains.
//   ENABLE_VSWITCH_H: 0, from TIE_LO_ESD (I/O domain, as the pin: GENERAL_IO_VDDIO_VOLTAGE; the
//     pumped supply VSWITCH is not used).
//   HLD_OVR: 0, ANALOG_EN: 0, ANALOG_SEL: 0, ANALOG_POL: 0 (the analog multiplexer is off; core
//     domain constants).
//   IB_MODE_SEL: 0 (input thresholds of the I/O supply), VTRIP_SEL: 0 (CMOS thresholds).
//   SLOW: 0 (the default edge rate).
//
// Attributes of the generic pad that the cell cannot honour, and so are not read:
//   slew_rate   (the cell has one edge rate bit, SLOW, which stays at its default),
//   schmitt_en  (the cell has no switchable hysteresis, only the two threshold sets),
//   keep_en     (the cell has no bus keeper),
//   od_en with the output off or on an input pad (the open drain mode applies to a driver; `od_en` of
//                a driving pad is DM = 100 above, and `virt_od_en` gives the open drain behaviour
//                of the generic pad in logic, as in this module too),
//   drive_strength[3:1] (as in the generic pad; the cell has two usable strengths).
// The pad types BidirTol, BidirOd and DualBidirTol are the same cell as BidirStd: the library has
// no voltage tolerant pad; the open drain mode of the cell serves the open drain pad types.
//
// `scanmode_i`, `clk_scan_i`, `pok_i` and `ScanRole` are not used, as in the generic pad.

module prim_pad_wrapper
  import prim_pad_wrapper_pkg::*;
#(
  parameter pad_type_e PadType = BidirStd,
  parameter scan_role_e ScanRole = NoScan
) (
  // This is only used for scanmode (not used in this adapter)
  input              clk_scan_i,
  input              scanmode_i,
  // Power sequencing signals (not used in this adapter)
  input pad_pok_t    pok_i,
  // Main Pad signals
  inout wire         inout_io, // bidirectional pad
  output logic       in_o,     // input data
  output logic       in_raw_o, // uninverted output data
  input              ie_i,     // input enable
  input              out_i,    // output data
  input              oe_i,     // output enable
  input pad_attr_t   attr_i    // additional pad attributes
);

  if (PadType == InputStd ||
      PadType == BidirStd ||
      PadType == BidirTol ||
      PadType == BidirOd ||
      PadType == DualBidirTol) begin : gen_digital

    // Input enable (active-high)
    logic ie;
    assign ie = ie_i & ~attr_i.input_disable;

    // Data and enable of the driver. An input pad never drives.
    logic out, oe;
    if (PadType == InputStd) begin : gen_input_only
      assign out = 1'b0;
      assign oe  = 1'b0;
    end else begin : gen_bidir
      // Output inversion and virtual open drain emulation, as in the generic pad.
      assign out = out_i ^ attr_i.invert;
      assign oe  = oe_i & ((attr_i.virt_od_en & ~out) | ~attr_i.virt_od_en);
    end

    // Pad pins by the drive modes above.
    logic       pad_out, pad_oe_n, pad_in;
    logic [2:0] pad_dm;
    assign pad_out  = oe ? out : attr_i.pull_select;
    assign pad_oe_n = ~(oe | attr_i.pull_en);
    always_comb begin
      if (oe) begin
        pad_dm = attr_i.od_en ? 3'b100 : (attr_i.drive_strength[0] ? 3'b110 : 3'b111);
      end else begin
        pad_dm = attr_i.pull_en ? 3'b111 : 3'b001;
      end
    end

    // The tie pins of the pad.
    logic tie_hi, tie_lo;

    sky130_ef_io__gpiov2_pad_wrapped u_pad (
      .PAD              ( inout_io  ),
      .IN               ( pad_in    ),
      .OUT              ( pad_out   ),
      .OE_N             ( pad_oe_n  ),
      .DM               ( pad_dm    ),
      .INP_DIS          ( ~ie       ),
      .ENABLE_H         ( tie_hi    ),
      .ENABLE_VDDA_H    ( tie_hi    ),
      .ENABLE_VDDIO     ( 1'b1      ),
      .ENABLE_INP_H     ( tie_hi    ),
      .HLD_H_N          ( tie_hi    ),
      .ENABLE_VSWITCH_H ( tie_lo    ),
      .HLD_OVR          ( 1'b0      ),
      .ANALOG_EN        ( 1'b0      ),
      .ANALOG_SEL       ( 1'b0      ),
      .ANALOG_POL       ( 1'b0      ),
      .IB_MODE_SEL      ( 1'b0      ),
      .VTRIP_SEL        ( 1'b0      ),
      .SLOW             ( 1'b0      ),
      .TIE_HI_ESD       ( tie_hi    ),
      .TIE_LO_ESD       ( tie_lo    )
    );

    assign in_raw_o = pad_in;
    // input inversion
    assign in_o = attr_i.invert ^ pad_in;

  end else if (PadType == AnalogIn0 || PadType == AnalogIn1) begin : gen_analog

    sky130_ef_io__analog_pad u_pad (
      .P_PAD ( inout_io )
    );

    assign in_raw_o = 1'b0;
    assign in_o     = 1'b0;

  end else begin : gen_invalid_config
    $error("prim_pad_wrapper: the pad type %0d has no pad cell of sky130_ef_io", PadType);
  end

endmodule : prim_pad_wrapper

// The pins of the GPIO pad that this adapter connects (every signal input of the cell is a port;
// the outputs IN_H and the pad pins other than PAD stay unconnected).
module sky130_ef_io__gpiov2_pad_wrapped (
  input        OUT,
  input        OE_N,
  input  [2:0] DM,
  input        INP_DIS,
  input        SLOW,
  input        VTRIP_SEL,
  input        IB_MODE_SEL,
  input        HLD_H_N,
  input        HLD_OVR,
  input        ENABLE_H,
  input        ENABLE_INP_H,
  input        ENABLE_VDDA_H,
  input        ENABLE_VSWITCH_H,
  input        ENABLE_VDDIO,
  input        ANALOG_EN,
  input        ANALOG_SEL,
  input        ANALOG_POL,
  output       IN,
  output       TIE_HI_ESD,
  output       TIE_LO_ESD,
  inout wire   PAD
);
endmodule

// The pins of the analog pad. The LEF of the cell (it has no Liberty file) gives its pins no
// direction and no use, so the library takes the LEF defaults, INPUT and SIGNAL (LEF/DEF 5.7,
// p. 196), and every pin, the supplies included, is an input port of the declaration. Only the
// net of the pad connects, to P_PAD; the core pin, the analog buses and the supply pins stay
// unconnected (the I/O ring connects the supplies by abutment, and the analog consumer is wired
// to the pad net).
module sky130_ef_io__analog_pad (
  input wire P_PAD,
  input wire P_CORE,
  input wire AMUXBUS_A,
  input wire AMUXBUS_B,
  input wire VCCD,
  input wire VCCHIB,
  input wire VDDA,
  input wire VDDIO,
  input wire VDDIO_Q,
  input wire VSSA,
  input wire VSSD,
  input wire VSSIO,
  input wire VSSIO_Q,
  input wire VSWITCH
);
endmodule
