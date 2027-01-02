// As tristate_basic with the enable polarity swapped (the negative control).
module tristate_swapped (
    input  logic       en,
    input  logic [3:0] a,
    output tri   [3:0] bus,
    output logic [3:0] rd
);
  assign bus = en ? 4'bzzzz : a;
  assign rd = bus;
endmodule
