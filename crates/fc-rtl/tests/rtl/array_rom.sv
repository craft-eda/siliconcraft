// A constant table in a localparam, read with a constant and a computed index.
module array_rom (
    input  logic [1:0] i,
    output logic [7:0] c,
    output logic [7:0] dyn,
    output logic [7:0] oob
);
  localparam logic [7:0] ROM[4] = '{8'h11, 8'h22, 8'h33, 8'h44};
  assign c = ROM[2];
  assign dyn = ROM[i];
  assign oob = ROM[4];
endmodule
