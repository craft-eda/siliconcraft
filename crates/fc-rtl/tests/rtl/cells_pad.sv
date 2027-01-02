// A pad of the sky130 I/O library that the RTL instantiates, and a buffer of a library on a pad wire
// in a module of its own.
module cells_pad (
  input logic out_i,
  input logic oe_ni,
  input logic [2:0] dm_i,
  output logic in_o,
  inout wire pad_io
);
  sky130_ef_io__gpiov2_pad_wrapped u_pad (
    .PAD(pad_io), .IN(in_o), .OUT(out_i), .OE_N(oe_ni), .DM(dm_i)
  );
endmodule
