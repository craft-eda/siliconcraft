// A tri-state driver and a bus read.
module tristate (
    input  logic       en,
    input  logic [3:0] a,
    output tri   [3:0] bus,
    output logic [3:0] rd
);
  assign bus = en ? a : 4'bzzzz;
  assign rd = bus;
endmodule
