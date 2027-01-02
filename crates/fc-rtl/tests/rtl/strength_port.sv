// A weak three-state driver on an output port, and a driver of the same net in the parent: the
// strengths decide between them (IEEE 1800-2023 23.3.3.1, 28.12).
module strength_port_leaf (
    input  logic en,
    input  logic d,
    output wire  y
);
  assign (weak0, weak1) y = en ? d : 1'bz;
endmodule

module strength_port (
    input  logic [1:0] en,
    input  logic [1:0] d,
    output wire        bus
);
  strength_port_leaf u (.en(en[0]), .d(d[0]), .y(bus));
  assign bus = en[1] ? d[1] : 1'bz;
endmodule
