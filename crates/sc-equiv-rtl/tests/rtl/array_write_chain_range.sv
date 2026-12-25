// A part with a computed base of an element that a computed index chooses.
module array_write_chain_range (
    input  logic [1:0] i,
    input  logic       j,
    output logic [7:0] o
);
  logic [3:0][7:0] d;
  always_comb begin
    d = '0;
    d[i][j+:2] = 2'b11;
  end
  assign o = d[0];
endmodule
