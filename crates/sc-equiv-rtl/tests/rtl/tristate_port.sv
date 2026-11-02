// z crosses a port connection in both directions.
module tristate_port_drv (
    input  logic       en,
    input  logic [3:0] d,
    output tri   [3:0] o
);
  assign o = en ? d : 'z;
endmodule

module tristate_port_cp (
    input  wire  [3:0] i,
    output logic [3:0] q
);
  assign q = i;
endmodule

module tristate_port (
    input  logic       en,
    input  logic [3:0] d,
    output wire  [3:0] bus,
    output logic [3:0] rd
);
  tristate_port_drv u (.en(en), .d(d), .o(bus));
  tristate_port_cp v (.i(bus), .q(rd));
endmodule
