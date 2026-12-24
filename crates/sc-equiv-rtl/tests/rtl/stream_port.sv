// Streaming concatenations as the connections of an input port and of an output port.
module stream_port_leaf (
    input logic [7:0] i,
    output logic [7:0] o
);
  assign o = i;
endmodule
module stream_port (
    input logic [7:0] a,
    output logic [7:0] y
);
  stream_port_leaf u (
      .i({<<3{a}}),
      .o({<<2{y}})
  );
endmodule
