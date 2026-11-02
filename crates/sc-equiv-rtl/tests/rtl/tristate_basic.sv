// A conditional assignment of z is a three-state driver (IEEE 1800-2023 6.6.1, 10.3.2); a
// variable assigned from the net keeps its drive.
module tristate_basic (
    input  logic       en,
    input  logic [3:0] a,
    output tri   [3:0] bus,
    output logic [3:0] rd
);
  assign bus = en ? a : 4'bzzzz;
  assign rd = bus;
endmodule
