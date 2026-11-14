// A pad ring: the inouts of the chip pass down through a ring of pad cells (an inout net of a
// module, connected to the inout port of each instance). Nothing in the design reads or drives
// a pad wire, so the inouts are wires of the attach list. `spare_io` is connected to the
// instance of the ring and to no logic; `pad_cell` leaves its own inout alone.
module pad_cell (
  input  logic oe_i,
  input  logic out_i,
  output logic in_o,
  inout  wire  pad_io
);
  assign in_o = out_i & oe_i;
endmodule

module padring (
  input  logic [1:0] oe_i,
  input  logic [1:0] out_i,
  output logic [1:0] in_o,
  inout  wire  [1:0] pad_io,
  inout  wire        spare_io
);
  for (genvar k = 0; k < 2; k++) begin : g_pad
    pad_cell u_pad (
      .oe_i  (oe_i[k]),
      .out_i (out_i[k]),
      .in_o  (in_o[k]),
      .pad_io(pad_io[k])
    );
  end
endmodule

module inout_padring (
  input  logic [1:0] oe_i,
  input  logic [1:0] out_i,
  output logic [1:0] in_o,
  inout  wire  [1:0] mio_io,
  inout  wire        spare_io,
  inout  wire        lone_io
);
  padring u_ring (
    .oe_i    (oe_i),
    .out_i   (out_i),
    .in_o    (in_o),
    .pad_io  (mio_io),
    .spare_io(spare_io)
  );
endmodule
