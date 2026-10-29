// A stream narrower than the output port or argument that it unpacks drops the right-most bits
// of the value, which a connection cannot do: an error of its own.
module sub_wide (
    output logic [15:0] o,
    input  logic [15:0] i
);
  assign o = i;
endmodule

module stream_narrow (
    input  logic [15:0] a,
    output logic [7:0]  y
);
  sub_wide u (
      .o({>>{y}}),
      .i(a)
  );
endmodule
